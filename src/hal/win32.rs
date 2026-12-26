//! Win32 interfaces. Device paths and battery identifiers stay in HAL.
use crate::hal::{CpuTime, Identity, Memory, smbios};
use windows::Win32::{
    Foundation::FILETIME,
    Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash},
    System::{
        Power::{
            CallNtPowerInformation, GetSystemPowerStatus, PROCESSOR_POWER_INFORMATION,
            ProcessorInformation, SYSTEM_POWER_STATUS,
        },
        SystemInformation::{
            GetLogicalProcessorInformationEx, GetSystemFirmwareTable, GlobalMemoryStatusEx,
            MEMORYSTATUSEX, RSMB, RelationProcessorCore,
        },
        Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetSystemTimes},
    },
};

pub mod asus;
pub mod battery;
pub mod brightness;
pub mod devices;
pub mod display;
pub mod graphics;
pub mod lenovo;
pub mod policy;
pub(crate) mod refresh;
pub mod storage;
pub mod strix;
pub mod thinkpad_light;
mod wmi;
pub use wmi::thermal_zones;

pub fn elevated() -> std::io::Result<bool> {
    use windows::{
        Win32::{
            Foundation::HANDLE,
            Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
            System::Threading::{GetCurrentProcess, OpenProcessToken},
        },
        core::Owned,
    };

    let mut token = HANDLE::default();
    let mut elevation = TOKEN_ELEVATION::default();
    // SAFETY: Owned closes the token. Both output buffers live through the calls.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = Owned::new(token);
        GetTokenInformation(
            *token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut 0,
        )?;
    }
    Ok(elevation.TokenIsElevated != 0)
}

// Windows battery unique IDs may contain a serial number. Never return the
// underlying text, even when the OS cannot produce a fingerprint.
fn fingerprint(value: &str) -> Option<String> {
    let mut bytes = [0; 32];
    // SAFETY: SHA-256's Windows 10 pseudo-handle takes a 32-byte digest.
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, value.as_bytes(), &mut bytes) }
        .ok()
        .ok()?;
    Some(format!(
        "{:016x}",
        u64::from_be_bytes(bytes[..8].try_into().ok()?)
    ))
}

fn text(data: &[u16]) -> Option<String> {
    let end = data.iter().position(|&c| c == 0)?;
    let decoded = String::from_utf16(&data[..end]).ok()?;
    let name = decoded.trim();
    (!name.is_empty() && !name.contains(char::is_control)).then(|| name.to_owned())
}

pub fn frequency(threads: u32) -> Option<f64> {
    if !(1..=4096).contains(&threads) {
        return None;
    }
    let mut info = vec![PROCESSOR_POWER_INFORMATION::default(); threads as usize];
    // SAFETY: ProcessorInformation requires no input and writes one record
    // per logical processor. The byte count covers exactly this allocation.
    unsafe {
        CallNtPowerInformation(
            ProcessorInformation,
            None,
            0,
            Some(info.as_mut_ptr().cast()),
            size_of_val(info.as_slice()) as u32,
        )
    }
    .ok()
    .ok()?;
    let mut total = 0u64;
    for cpu in info {
        if cpu.CurrentMhz == 0 {
            return None;
        }
        total += u64::from(cpu.CurrentMhz);
    }
    Some(total as f64 / f64::from(threads))
}

pub fn identity() -> Identity {
    // SAFETY: windows-rs passes the slice length for each buffer. A missing
    // buffer is a size query. Reject a growing table before parsing.
    let size = unsafe { GetSystemFirmwareTable(RSMB, 0, None) } as usize;
    let mut identity = Identity::default();
    if (8..=4 * 1024 * 1024).contains(&size) {
        let mut data = vec![0u8; size];
        // SAFETY: exclusive buffer covering the advertised capacity.
        let len = unsafe { GetSystemFirmwareTable(RSMB, 0, Some(&mut data)) } as usize;
        // The RawSMBIOSData header contains the actual table length.
        let table_len = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
        if let Some(table) = data.get(8..len).and_then(|table| table.get(..table_len)) {
            identity = smbios::identify(table);
        }
    }
    identity
}

pub fn snapshot_identity() -> Identity {
    let mut identity = identity();
    identity.cores = active_cores().or(identity.cores);
    identity
}

pub fn threads() -> Option<usize> {
    // SAFETY: this call has no pointer arguments or side effects.
    let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
    (count > 0).then_some(count as usize)
}

fn active_cores() -> Option<usize> {
    let mut len = 0u32;
    // SAFETY: a null buffer requests the number of bytes needed.
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut len) };
    if !(8..=4 * 1024 * 1024).contains(&len) {
        return None;
    }
    let mut buffer = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: the buffer is aligned and covers at least len bytes.
    unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            Some(buffer.as_mut_ptr().cast()),
            &mut len,
        )
    }
    .ok()?;
    // SAFETY: the initialized u64s can be read as bytes for the lifetime
    // of the backing buffer. Each variable-sized record describes one core.
    let data =
        unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), buffer.len() * 8) };
    let mut records = data.get(..len as usize)?;
    let mut count = 0;
    while !records.is_empty() {
        let size = u32::from_le_bytes(records.get(4..8)?.try_into().ok()?) as usize;
        if size < 8 {
            return None;
        }
        records = records.get(size..)?;
        count += 1;
    }
    (count != 0).then_some(count)
}

pub fn cpu_time() -> Option<CpuTime> {
    let (mut idle, mut kernel, mut user) = Default::default();
    // SAFETY: all three outputs refer to distinct initialized FILETIMEs.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Some(CpuTime {
        total: ticks(kernel).checked_add(ticks(user))?,
        idle: ticks(idle),
    })
}

pub fn memory() -> Option<Memory> {
    let mut data = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: output is initialized, with its required size field filled in.
    unsafe { GlobalMemoryStatusEx(&mut data) }.ok()?;
    Some(Memory {
        total_bytes: data.ullTotalPhys,
        available_bytes: data.ullAvailPhys,
    })
}

#[derive(Debug, Default)]
pub struct Power {
    pub ac: Option<bool>,
    pub percent: Option<u8>,
    pub charging: bool,
}

pub fn power() -> Power {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: exclusive initialized output of the size required by Win32.
    if unsafe { GetSystemPowerStatus(&mut status) }.is_err() {
        return Power::default();
    }
    Power {
        ac: match status.ACLineStatus {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        },
        percent: (status.BatteryFlag & 128 == 0 && status.BatteryLifePercent <= 100)
            .then_some(status.BatteryLifePercent),
        charging: status.BatteryFlag != 255 && status.BatteryFlag & 8 != 0,
    }
}
