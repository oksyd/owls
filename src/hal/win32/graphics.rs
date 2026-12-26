//! On-demand DXCore guard. Ordinary status polls must not initialize a
//! graphics runtime, load a vendor API, or wake an idle discrete adapter.
use super::devices::{self, State};
use std::{ffi::c_void, ptr};
use windows::{
    Win32::{
        Foundation::{HANDLE, LUID, WAIT_ABANDONED, WAIT_OBJECT_0},
        Graphics::DXCore::*,
        System::{
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId},
            Threading::{
                CreateMutexW, GetCurrentProcessId, OpenProcess, PROCESS_NAME_FORMAT,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, ReleaseMutex,
                WaitForSingleObject,
            },
        },
    },
    core::{GUID, HRESULT, Interface, Owned, PCWSTR, PWSTR, s, w},
};

pub fn local_console() -> bool {
    let mut session = 0;
    // SAFETY: only our own PID is queried, with an initialized session output.
    unsafe {
        ProcessIdToSessionId(GetCurrentProcessId(), &mut session).is_ok()
            && session != 0
            && session != u32::MAX
            && session == WTSGetActiveConsoleSessionId()
    }
}

/// Serialize display changes and ROG GPU transitions across desktop processes.
pub(crate) struct DisplayGuard(Owned<HANDLE>);

#[derive(Clone, Copy)]
pub(crate) enum Driver {
    Asus,
    AsusKeyboard,
    LenovoPm,
    LenovoBios,
    Backlight,
    PowerPlan,
}

impl DisplayGuard {
    pub(crate) fn acquire() -> Option<Self> {
        Self::named(w!("Local\\OwlsDisplayGuard"), 0)
    }

    /// Exclusive ownership of automatic laptop controls in this desktop
    /// session. Separate from the short lock for each display change.
    pub(crate) fn acquire_policy() -> Option<Self> {
        Self::named(w!("Local\\OwlsLaptopPolicy"), 0)
    }

    /// A local reader and an elevated desktop each own a provider. Hold the
    /// same session mutex on the calling thread for the entire driver call.
    pub(crate) fn driver(driver: Driver) -> Option<Self> {
        Self::named(
            match driver {
                Driver::Asus => w!("Local\\OwlsAsus"),
                Driver::AsusKeyboard => w!("Local\\OwlsAsusKeyboard"),
                Driver::LenovoPm => w!("Local\\OwlsLenovoPm"),
                Driver::LenovoBios => w!("Local\\OwlsLenovoBios"),
                Driver::Backlight => w!("Local\\OwlsBacklight"),
                Driver::PowerPlan => w!("Local\\OwlsPowerPlan"),
            },
            150,
        )
    }

    fn named(name: PCWSTR, wait_ms: u32) -> Option<Self> {
        // SAFETY: one guard may own this per-session mutex. The same thread
        // keeps it through confirmation and any required restoration.
        let mutex = unsafe { Owned::new(CreateMutexW(None, false, name).ok()?) };
        // SAFETY: bounded wait on our live handle.
        // WAIT_ABANDONED also transfers ownership. No shared data is trusted
        // here, and the display binding is examined again under the lock.
        if matches!(
            unsafe { WaitForSingleObject(*mutex, wait_ms) },
            WAIT_OBJECT_0 | WAIT_ABANDONED
        ) {
            Some(Self(mutex))
        } else {
            None
        }
    }
}

impl Drop for DisplayGuard {
    fn drop(&mut self) {
        // SAFETY: the owning thread releases the mutex before closing it.
        let _ = unsafe { ReleaseMutex(*self.0) };
    }
}

pub struct Adapter {
    pub id: String,
    pub luid: LUID,
    pub integrated: bool,
    pub detachable: bool,
    pub users: Option<Vec<u32>>,
}

pub enum Clients {
    Skip,
    Discrete,
    All,
}

// Windows-rs 0.62 lacks these two records from Microsoft's dxcore_interface.h:
// https://github.com/microsoft/DirectX-Headers/blob/main/include/directx/dxcore_interface.h
const PROCESS_SET: DXCoreAdapterState = DXCoreAdapterState(8);

#[repr(C)]
struct ProcessQuery {
    capacity: u32,
    ids: *mut u32,
}

#[repr(C)]
struct Counts {
    written: u32,
    total: u32,
}

fn users(gpu: &IDXCoreAdapter) -> Option<Vec<u32>> {
    // SAFETY: the runtime must explicitly advertise this state query.
    if !unsafe { gpu.IsQueryStateSupported(PROCESS_SET) } {
        return None;
    }
    let mut ids = vec![0; 4096];
    let input = ProcessQuery {
        capacity: ids.len() as u32,
        ids: ids.as_mut_ptr(),
    };
    let mut counts = Counts {
        written: u32::MAX,
        total: u32::MAX,
    };
    // SAFETY: caller-owned PID buffer and count fields remain valid
    // throughout the synchronous DXCore query. Reject partial results.
    unsafe {
        gpu.QueryState(
            PROCESS_SET,
            size_of_val(&input),
            Some(ptr::from_ref(&input).cast()),
            size_of_val(&counts),
            ptr::from_mut(&mut counts).cast(),
        )
    }
    .ok()?;
    complete(ids, counts)
}

fn complete(mut ids: Vec<u32>, counts: Counts) -> Option<Vec<u32>> {
    if counts.written != counts.total || counts.total as usize > ids.len() {
        return None;
    }
    ids.truncate(counts.written as usize);
    Some(ids)
}

// SAFETY: T must be a plain-data buffer of the requested property type.
unsafe fn property<T: Default>(gpu: &IDXCoreAdapter, key: DXCoreAdapterProperty) -> Option<T> {
    let mut value = T::default();
    // SAFETY: verify the size before passing the typed output pointer.
    unsafe {
        if !gpu.IsPropertySupported(key) || gpu.GetPropertySize(key).ok()? != size_of::<T>() {
            return None;
        }
        gpu.GetProperty(key, size_of::<T>(), ptr::from_mut(&mut value).cast())
            .ok()?;
    }
    Some(value)
}

fn flag(gpu: &IDXCoreAdapter, key: DXCoreAdapterProperty) -> Option<bool> {
    // SAFETY: DXCore Boolean properties are one-byte C++ bools. Accept
    // only their canonical representations without constructing invalid bools.
    match unsafe { property::<u8>(gpu, key) }? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

fn updating(gpu: &IDXCoreAdapter) -> Option<bool> {
    let mut busy = 0xffu8;
    // SAFETY: this state has no input and one Boolean output.
    unsafe {
        gpu.QueryState(
            IsDriverUpdateInProgress,
            0,
            None,
            1,
            ptr::from_mut(&mut busy).cast(),
        )
    }
    .ok()?;
    Some(busy != 0)
}

/// Match the live hardware adapters to *all* present PCI display devices.
/// A missing, stale, ambiguous or unstarted adapter is not an idle adapter.
pub fn adapters(clients: Clients) -> Option<Vec<Adapter>> {
    type CreateFactory = unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;
    // SAFETY: resolve only the OS-provided export, so older Windows versions
    // without DXCore can start Owls. Release the module after all interfaces.
    let module = unsafe {
        Owned::new(LoadLibraryExW(w!("dxcore.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?)
    };
    // SAFETY: DXCoreCreateAdapterFactory has the documented COM IID/out ABI.
    let factory = unsafe {
        let proc = GetProcAddress(*module, s!("DXCoreCreateAdapterFactory"))?;
        let create =
            std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateFactory>(proc);
        let mut raw = ptr::null_mut();
        create(&IDXCoreAdapterFactory::IID, &mut raw).ok().ok()?;
        if raw.is_null() {
            return None;
        }
        IDXCoreAdapterFactory::from_raw(raw)
    };
    // SAFETY: only enumerate graphics adapters, with no graphics device creation.
    let list: IDXCoreAdapterList =
        unsafe { factory.CreateAdapterList(&[DXCORE_ADAPTER_ATTRIBUTE_D3D11_GRAPHICS]) }.ok()?;
    // SAFETY: list is alive, and checked for staleness after enumeration.
    let count = unsafe { list.GetAdapterCount() };
    if !(1..=64).contains(&count) {
        return None;
    }
    let mut pci = devices::graphics();
    let mut result = Vec::new();
    for index in 0..count {
        // SAFETY: indices come from this list's count.
        let gpu: IDXCoreAdapter = unsafe { list.GetAdapter(index) }.ok()?;
        if !flag(&gpu, IsHardware)? {
            continue;
        }
        if updating(&gpu)? {
            return None;
        }
        // SAFETY: both fixed-size property types match dxcore_interface.h.
        let id: DXCoreHardwareID = unsafe { property(&gpu, HardwareID) }?;
        let luid: LUID = unsafe { property(&gpu, InstanceLuid) }?;
        let pair = Some((id.vendorID, id.deviceID));
        let index = pci.iter().position(|d| d.pci == pair)?;
        let device = pci.swap_remove(index);
        if device.state != State::Started
            || pci.iter().any(|d| d.pci == pair)
            || luid == LUID::default()
            || result.iter().any(|a: &Adapter| a.luid == luid)
        {
            return None;
        }
        let integrated = flag(&gpu, IsIntegrated)?;
        let detachable = flag(&gpu, IsDetachable)?;
        let users = match clients {
            Clients::Skip => None,
            Clients::Discrete if integrated => None,
            _ => Some(users(&gpu)?),
        };
        // SAFETY: gpu remains alive until the end of this iteration.
        if !unsafe { gpu.IsValid() } {
            return None;
        }
        result.push(Adapter {
            id: format!("gpu-{}", device.key),
            luid,
            integrated,
            detachable,
            users,
        });
    }
    // SAFETY: the list and its factory are still alive.
    if !pci.is_empty() || result.is_empty() || unsafe { list.IsStale() } {
        return None;
    }
    Some(result)
}

/// Only the image basename may leave HAL. A process that exits or denies
/// access still counts as a GPU user for the switch guard.
pub fn image_name(pid: u32) -> Option<String> {
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    // SAFETY: request limited metadata only. The scoped process handle is
    // closed immediately after the query and len bounds the WCHAR buffer.
    unsafe {
        let process = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        QueryFullProcessImageNameW(
            *process,
            PROCESS_NAME_FORMAT::default(),
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
    }
    basename(&String::from_utf16(path.get(..len as usize)?).ok()?)
}

fn basename(path: &str) -> Option<String> {
    let name = path.rsplit(['/', '\\']).next()?;
    (!name.is_empty() && !name.contains(char::is_control)).then(|| name.chars().take(128).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ownership_excludes_other_threads_until_release() {
        let acquire = || DisplayGuard::named(w!("Local\\OwlsSessionGuardTest"), 0);
        let owner = acquire().unwrap();
        assert!(
            !std::thread::spawn(move || acquire().is_some())
                .join()
                .unwrap()
        );
        drop(owner);
        assert!(
            std::thread::spawn(move || acquire().is_some())
                .join()
                .unwrap()
        );
    }

    #[test]
    fn only_a_complete_empty_client_list_counts_as_idle() {
        let query = |written, total| complete(vec![34, 42], Counts { written, total });
        assert_eq!(query(0, 0), Some(vec![]));
        assert_eq!(query(1, 1), Some(vec![34]));
        assert_eq!(query(0, 1), None);
        assert_eq!(query(3, 3), None);
        assert_eq!(query(u32::MAX, u32::MAX), None);
    }

    #[test]
    fn process_names_never_include_paths() {
        assert_eq!(
            basename(r"C:\Users\private\app.exe").as_deref(),
            Some("app.exe")
        );
        assert_eq!(basename("C:/Users/private/"), None);
        assert_eq!(basename("app\n.exe"), None);
    }
}
