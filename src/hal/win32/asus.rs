//! Fixed ASUS System Control Interface operations. The ATKACPI framing
//! follows the public Windows interoperability reference in G-Helper's
//! app/AsusACPI.cs. Endpoint IDs and status bits are also documented by
//! include/linux/platform_data/x86/asus-wmi.h. No arbitrary ACPI calls.
use windows::{
    Win32::{
        Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE},
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::IO::DeviceIoControl,
    },
    core::{Owned, w},
};

mod commands;
pub mod hid;
mod settings;
mod wmi;
pub use commands::{Command, Limit};
pub use settings::{Feature, Setting};

const ATK_METHOD: u32 = 0x0022_240c;
const READ: u32 = u32::from_le_bytes(*b"DSTS");
const SET: u32 = u32::from_le_bytes(*b"DEVS");

#[derive(Clone, Copy)]
#[repr(u32)]
enum Endpoint {
    Mux = 0x0009_0016,
    XgConnected = 0x0009_0018,
    XgEnabled = 0x0009_0019,
    Eco = 0x0009_0020,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Eco(bool),
    HybridMux(bool),
}

impl Change {
    fn request(self) -> [u32; 4] {
        let (endpoint, value) = match self {
            Self::Eco(value) => (Endpoint::Eco, value),
            Self::HybridMux(value) => (Endpoint::Mux, value),
        };
        [SET, 8, endpoint as u32, value.into()]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flags {
    pub eco: Option<bool>,
    pub hybrid_mux: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Denied,
    Unavailable,
    Missing,
    InvalidReply,
    Rejected,
    Changed,
}

fn decode(status: u32) -> Result<Option<bool>, Error> {
    match status {
        0 | 0xffff_fffe => Ok(None),
        0x0001_0000 => Ok(Some(false)),
        0x0001_0001 => Ok(Some(true)),
        _ => Err(Error::InvalidReply),
    }
}

enum Transport {
    Atk(Owned<HANDLE>),
    Wmi(wmi::Gpu),
}

pub struct Interface {
    transport: Transport,
    writable: bool,
}

fn missing_device(code: windows::core::HRESULT) -> bool {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
    [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND]
        .iter()
        .any(|error| code == error.to_hresult())
}

impl Interface {
    pub fn open(writable: bool) -> Result<Self, Error> {
        let access = if writable {
            GENERIC_READ | GENERIC_WRITE
        } else {
            GENERIC_READ
        };
        // SAFETY: the driver path is fixed and NUL-terminated. A successful
        // open transfers a unique reference to this synchronous handle.
        let file = unsafe {
            CreateFileW(
                w!(r"\\.\ATKACPI"),
                access.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };
        // Select a firmware transport before issuing any requests. Never
        // fail over after access denial, an I/O error or a partial write.
        let transport = match file {
            // SAFETY: CreateFileW transferred a unique handle on success.
            Ok(handle) => Transport::Atk(unsafe { Owned::new(handle) }),
            Err(err) if missing_device(err.code()) => Transport::Wmi(wmi::Gpu::open(writable)?),
            Err(err) if err.code() == windows::Win32::Foundation::E_ACCESSDENIED => {
                return Err(Error::Denied);
            }
            Err(_) => return Err(Error::Unavailable),
        };
        Ok(Self {
            transport,
            writable,
        })
    }

    pub fn wmi_instance(&self) -> Option<&str> {
        match &self.transport {
            Transport::Atk(_) => None,
            Transport::Wmi(gpu) => Some(gpu.instance()),
        }
    }

    pub fn source(&self) -> &'static str {
        match &self.transport {
            Transport::Atk(_) => "ATKACPI",
            Transport::Wmi(_) => wmi::CLASS,
        }
    }

    fn issue(&self, input: [u32; 4]) -> Result<u32, Error> {
        let Transport::Atk(handle) = &self.transport else {
            return Err(Error::Unavailable);
        };
        let mut output = [0u32; 4];
        let mut count = 0;
        // SAFETY: fixed 16-byte buffers containing only integer fields.
        // The synchronous driver call borrows both until it returns.
        unsafe {
            DeviceIoControl(
                **handle,
                ATK_METHOD,
                Some(input.as_ptr().cast()),
                size_of_val(&input) as u32,
                Some(output.as_mut_ptr().cast()),
                size_of_val(&output) as u32,
                Some(&mut count),
                None,
            )
        }
        .map_err(|err| {
            if err.code() == windows::Win32::Foundation::E_ACCESSDENIED {
                Error::Denied
            } else {
                Error::Unavailable
            }
        })?;
        if !(4..=16).contains(&count) {
            return Err(Error::InvalidReply);
        }
        Ok(output[0])
    }

    fn read(&self, endpoint: Endpoint) -> Result<Option<bool>, Error> {
        let status = match &self.transport {
            Transport::Atk(_) => self.issue([READ, 8, endpoint as u32, 0])?,
            Transport::Wmi(gpu) => gpu.status(endpoint)?,
        };
        decode(status)
    }

    pub fn flags(&self) -> Result<Flags, Error> {
        Ok(Flags {
            eco: self.read(Endpoint::Eco)?,
            hybrid_mux: self.read(Endpoint::Mux)?,
        })
    }

    pub fn external_gpu(&self) -> Result<bool, Error> {
        Ok(self.xg_connected()? == Some(true) || self.read(Endpoint::XgEnabled)? == Some(true))
    }

    pub fn xg_connected(&self) -> Result<Option<bool>, Error> {
        self.read(Endpoint::XgConnected)
    }

    pub fn apply(&self, change: Change, deadline: std::time::Instant) -> Result<(), Error> {
        if !self.writable {
            return Err(Error::Denied);
        }
        if std::time::Instant::now() >= deadline {
            return Err(Error::Changed);
        }
        let result = match &self.transport {
            Transport::Atk(_) => self.issue(change.request())?,
            Transport::Wmi(gpu) => gpu.apply(change, deadline)?,
        };
        if result != 1 {
            return Err(Error::Rejected);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_absent_device_allows_the_wmi_fallback() {
        use windows::Win32::Foundation::{
            E_ACCESSDENIED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION,
        };
        assert!(missing_device(ERROR_FILE_NOT_FOUND.to_hresult()));
        assert!(missing_device(ERROR_PATH_NOT_FOUND.to_hresult()));
        assert!(!missing_device(ERROR_SHARING_VIOLATION.to_hresult()));
        assert!(!missing_device(E_ACCESSDENIED));
    }

    #[test]
    fn only_unambiguous_firmware_status_is_trusted() {
        assert_eq!(decode(0), Ok(None));
        assert_eq!(decode(0xffff_fffe), Ok(None));
        assert_eq!(decode(0x10000), Ok(Some(false)));
        assert_eq!(decode(0x10001), Ok(Some(true)));
        for n in [1, 0x10002, 0x10101, 0xffff_ffff] {
            assert_eq!(decode(n), Err(Error::InvalidReply));
        }
    }

    #[test]
    fn commands_have_fixed_endpoints_and_distinct_polarity() {
        assert_eq!(Change::Eco(true).request(), [0x53564544, 8, 0x90020, 1]);
        assert_eq!(Change::Eco(false).request()[3], 0);
        assert_eq!(
            Change::HybridMux(false).request(),
            [0x53564544, 8, 0x90016, 0]
        );
        assert_eq!(Change::HybridMux(true).request()[3], 1);
    }
}
