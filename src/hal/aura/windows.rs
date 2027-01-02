//! Native Aura motherboard reports. The 65-byte Windows HID buffer
//! already includes the Aura report ID in its first byte.
use super::{ACCESS, AMBIGUOUS, IO, PID, REPORT, Transport, VID};
use crate::{core::Failure, hal::win32::asus::hid};
use windows::{
    Win32::{
        Devices::HumanInterfaceDevice::{
            HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS, HidD_FreePreparsedData,
            HidD_GetAttributes, HidD_GetPreparsedData, HidP_GetCaps, HidP_InitializeReportForID,
            HidP_Input, HidP_Output, PHIDP_PREPARSED_DATA,
        },
        Foundation::{
            ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, GENERIC_READ, GENERIC_WRITE, HANDLE,
            WAIT_TIMEOUT, WIN32_ERROR,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, OPEN_EXISTING, ReadFile, WriteFile,
        },
        System::{
            IO::{CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED},
            Threading::CreateEventW,
        },
    },
    core::{Owned, PCWSTR},
};

const TIMEOUT_MS: u32 = 200;

pub(super) struct Device {
    file: Owned<HANDLE>,
    identity: String,
}

fn io_error() -> Failure {
    Failure::new(8, IO)
}

fn candidate(path: &str) -> bool {
    path.strip_prefix(&format!(r"\\?\hid#vid_{VID:04x}&pid_{PID:04x}"))
        .is_some_and(|suffix| suffix.starts_with(['&', '#']))
}

fn matches_caps(caps: &HIDP_CAPS) -> bool {
    caps.UsagePage == 0xff72
        && caps.Usage == 0x00a1
        && caps.InputReportByteLength == 65
        && caps.OutputReportByteLength == 65
}

fn inspect(file: HANDLE) -> Result<Option<u16>, Failure> {
    let mut attrs = HIDD_ATTRIBUTES {
        Size: size_of::<HIDD_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    // SAFETY: the device handle stays open and Size describes the output buffer.
    if unsafe { HidD_GetAttributes(file, &mut attrs) } == 0 {
        return Err(io_error());
    }
    if (attrs.VendorID, attrs.ProductID) != (VID, PID) {
        return Ok(None);
    }
    let mut data = PHIDP_PREPARSED_DATA::default();
    // SAFETY: HID allocates the descriptor for this open collection.
    if unsafe { HidD_GetPreparsedData(file, &mut data) } == 0 {
        return Err(io_error());
    }
    let mut caps = HIDP_CAPS::default();
    // SAFETY: the descriptor is live during both parser calls and freed
    // exactly once below. Initializing a report sends nothing to the device.
    let valid = unsafe {
        HidP_GetCaps(data, &mut caps) == HIDP_STATUS_SUCCESS
            && matches_caps(&caps)
            && [HidP_Input, HidP_Output].into_iter().all(|kind| {
                let mut buffer = [0; 65];
                HidP_InitializeReportForID(kind, REPORT, data, &mut buffer) == HIDP_STATUS_SUCCESS
                    && buffer[0] == REPORT
            })
    };
    // SAFETY: this is the descriptor returned by HidD_GetPreparsedData above.
    unsafe { HidD_FreePreparsedData(data) };
    Ok(valid.then_some(attrs.VersionNumber))
}

impl Device {
    pub(super) fn open() -> Result<Option<Self>, Failure> {
        let paths = hid::paths().ok_or_else(io_error)?;
        let mut found = None;
        for path in paths
            .split_inclusive(|&c| c == 0)
            .take_while(|p| p.len() > 1)
        {
            let Some(name) = path.strip_suffix(&[0]) else {
                return Err(io_error());
            };
            let identity = String::from_utf16_lossy(name).to_ascii_lowercase();
            if !candidate(&identity) {
                continue;
            }
            // SAFETY: the CM interface path is NUL-terminated. Keep the same
            // checked handle for the transaction and disallow concurrent writers.
            let file = unsafe {
                let handle = CreateFileW(
                    PCWSTR(path.as_ptr()),
                    (GENERIC_READ | GENERIC_WRITE).0,
                    FILE_SHARE_READ,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    None,
                )
                .map_err(|_| Failure::new(4, ACCESS))?;
                Owned::new(handle)
            };
            let Some(version) = inspect(*file)? else {
                continue;
            };
            if found.is_some() {
                return Err(Failure::new(6, AMBIGUOUS));
            }
            found = Some(Self {
                file,
                identity: format!("{identity}:{version}"),
            });
        }
        Ok(found)
    }

    pub(super) fn identity(&self) -> &str {
        &self.identity
    }

    fn transfer(
        &mut self,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> windows::core::Result<()>,
    ) -> Result<usize, Failure> {
        // SAFETY: unnamed manual-reset event owned until this transfer completes.
        let event =
            unsafe { Owned::new(CreateEventW(None, true, false, None).map_err(|_| io_error())?) };
        let mut operation = OVERLAPPED {
            hEvent: *event,
            ..Default::default()
        };
        let op = &raw mut operation;
        let file = *self.file;
        if let Err(err) = start(file, op)
            && err.code() != ERROR_IO_PENDING.to_hresult()
        {
            return Err(io_error());
        }
        let mut count = 0;
        // SAFETY: the file, event, operation and packet all live through
        // completion. Cancellation alone does not release the kernel's buffers.
        unsafe {
            if let Err(wait) = GetOverlappedResultEx(file, op, &mut count, TIMEOUT_MS, false) {
                let _ = CancelIoEx(file, Some(op));
                // An operation can finish just as its deadline expires.
                // Preserve a completed report and distinguish a silent
                // controller from a failed or disconnected device.
                if let Err(end) = GetOverlappedResult(file, op, &mut count, true) {
                    if wait.code() == WIN32_ERROR(WAIT_TIMEOUT.0).to_hresult()
                        && end.code() == ERROR_OPERATION_ABORTED.to_hresult()
                    {
                        return Ok(0);
                    }
                    return Err(io_error());
                }
            }
        }
        if count == 0 {
            return Err(io_error());
        }
        Ok(count as usize)
    }
}

impl Transport for Device {
    fn write(&mut self, packet: &[u8; 65]) -> Result<(), Failure> {
        if packet[0] != REPORT {
            return Err(io_error());
        }
        // SAFETY: transfer waits for completion before releasing the report.
        let n =
            self.transfer(|file, op| unsafe { WriteFile(file, Some(packet), None, Some(op)) })?;
        if n != packet.len() {
            return Err(io_error());
        }
        Ok(())
    }

    fn read(&mut self, packet: &mut [u8; 65]) -> Result<usize, Failure> {
        // SAFETY: transfer waits for completion before returning the mutable buffer.
        self.transfer(|file, op| unsafe { ReadFile(file, Some(packet), None, Some(op)) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclude_other_asus_products_and_lookalike_paths() {
        assert!(candidate(r"\\?\hid#vid_0b05&pid_18f3&mi_02#..."));
        assert!(!candidate(r"\\?\hid#vid_0b05&pid_18f30#..."));
        assert!(!candidate(r"\\?\hid#vid_0b05&pid_1866#..."));
        assert!(!candidate(r"\\?\hid#vid_1234&pid_18f3#..."));
    }

    #[test]
    fn only_accept_the_vendor_collection_with_full_duplex_reports() {
        let caps = HIDP_CAPS {
            UsagePage: 0xff72,
            Usage: 0xa1,
            InputReportByteLength: 65,
            OutputReportByteLength: 65,
            ..Default::default()
        };
        assert!(matches_caps(&caps));
        assert!(!matches_caps(&HIDP_CAPS {
            UsagePage: 1,
            ..caps
        }));
        assert!(!matches_caps(&HIDP_CAPS { Usage: 2, ..caps }));
        assert!(!matches_caps(&HIDP_CAPS {
            InputReportByteLength: 64,
            ..caps
        }));
        assert!(!matches_caps(&HIDP_CAPS {
            OutputReportByteLength: 0,
            ..caps
        }));
    }
}
