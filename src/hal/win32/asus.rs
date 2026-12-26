//! Fixed ASUS System Control Interface operations. The ATKACPI framing
//! follows the public Windows interoperability reference in G-Helper's
//! app/AsusACPI.cs. Endpoint IDs and status bits are also documented by
//! include/linux/platform_data/x86/asus-wmi.h. No arbitrary ACPI calls.
use crate::hal::rog::{DSTS_USER_BIOS, Mode, Policy};
use windows::{
    Win32::{
        Foundation::{E_ACCESSDENIED, GENERIC_READ, GENERIC_WRITE, HANDLE},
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
pub use crate::hal::rog::Error;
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
    Thermal = 0x0012_0075,
    VivoThermal = 0x0011_0019,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Eco(bool),
    HybridMux(bool),
}

// Only these typed writes are shared by ATKACPI and WMNB. Keep the public
// GPU API separate so thermal requests always pass the command checks.
enum Devs {
    Graphics(Change),
    Thermal(Policy, Mode),
}

impl Devs {
    fn request(self) -> [u32; 4] {
        let (endpoint, value) = match self {
            Self::Graphics(Change::Eco(value)) => (Endpoint::Eco, u32::from(value)),
            Self::Graphics(Change::HybridMux(value)) => (Endpoint::Mux, u32::from(value)),
            Self::Thermal(policy, mode) => {
                let endpoint = match policy {
                    Policy::Rog | Policy::M16 => Endpoint::Thermal,
                    Policy::Vivo => Endpoint::VivoThermal,
                };
                (endpoint, policy.encode(mode))
            }
        };
        [SET, 8, endpoint as u32, value]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flags {
    pub eco: Option<bool>,
    pub hybrid_mux: Option<bool>,
}

fn decode(status: u32) -> Result<Option<bool>, Error> {
    if matches!(status, 0 | 0xffff_fffe) {
        return Ok(None);
    }
    // ASUS_WMI_DSTS_USER_BIT and BIOS_BIT are metadata. Require presence
    // and exactly one boolean payload, never an unknown or reserved bit.
    // https://github.com/torvalds/linux/blob/master/include/linux/platform_data/x86/asus-wmi.h
    match status & !DSTS_USER_BIOS {
        0x0001_0000 => Ok(Some(false)),
        0x0001_0001 => Ok(Some(true)),
        _ => Err(Error::InvalidReply),
    }
}

#[derive(Clone, Copy)]
pub struct GpuStatus {
    pub eco: Result<Option<bool>, Error>,
    pub mux: Result<Option<bool>, Error>,
}

impl GpuStatus {
    pub fn flags(self) -> Result<Flags, Error> {
        Ok(Flags {
            eco: self.eco?,
            hybrid_mux: self.mux?,
        })
    }

    pub fn needs_fallback(self) -> bool {
        match (self.eco, self.mux) {
            (Err(Error::Denied), _) | (_, Err(Error::Denied)) => false,
            (Ok(None), Ok(None)) | (Err(_), _) | (_, Err(_)) => true,
            _ => false,
        }
    }

    // Select one transport without combining samples or overriding a known
    // flag. A partial reading can identify an active mode for display, but
    // flags() must still succeed before a control can be created.
    pub fn accepts(self, other: Self) -> bool {
        if !self.needs_fallback() {
            return false;
        }
        let Ok(other) = other.flags() else {
            return !matches!(self.eco, Ok(Some(_)))
                && !matches!(self.mux, Ok(Some(_)))
                && matches!(
                    (other.eco, other.mux),
                    (Ok(Some(true)), Err(_)) | (Err(_), Ok(Some(false)))
                );
        };
        let matches = |read, flag| match read {
            Ok(Some(value)) => flag == Some(value),
            _ => true,
        };
        (other.eco.is_some() || other.hybrid_mux.is_some())
            && matches(self.eco, other.eco)
            && matches(self.mux, other.hybrid_mux)
    }
}

enum Transport {
    Atk(Owned<HANDLE>),
    Wmi(wmi::Wmnb),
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
        // Some ATKACPI versions expect a duplex handle even for DSTS.
        // Write authorization remains separate and is checked by each DEVS path.
        // SAFETY: the driver path is fixed and NUL-terminated. A successful
        // open transfers a unique reference to this synchronous handle.
        let open = |access| unsafe {
            CreateFileW(
                w!(r"\\.\ATKACPI"),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };
        let mut file = open((GENERIC_READ | GENERIC_WRITE).0);
        if !writable && file.as_ref().is_err_and(|e| e.code() == E_ACCESSDENIED) {
            file = open(GENERIC_READ.0);
        }
        // A missing device can use WMNB directly. GPU and thermal probes may
        // also check WMNB after an empty read. Writes never change paths.
        let transport = match file {
            // SAFETY: CreateFileW transferred a unique handle on success.
            Ok(handle) => Transport::Atk(unsafe { Owned::new(handle) }),
            Err(err) if missing_device(err.code()) => return Self::open_wmi(writable),
            // Windows can allow WMI queries without access to the device
            // handle. This path never opens DEVS.
            Err(err) if !writable && err.code() == E_ACCESSDENIED => {
                return Self::open_wmi(false).map_err(|_| Error::Denied);
            }
            Err(err) if err.code() == E_ACCESSDENIED => return Err(Error::Denied),
            Err(_) => return Err(Error::Unavailable),
        };
        Ok(Self {
            transport,
            writable,
        })
    }

    pub fn open_wmi(writable: bool) -> Result<Self, Error> {
        Ok(Self {
            transport: Transport::Wmi(wmi::Wmnb::open(writable)?),
            writable,
        })
    }

    pub fn wmi_instance(&self) -> Option<&str> {
        match &self.transport {
            Transport::Atk(_) => None,
            Transport::Wmi(wmnb) => Some(wmnb.instance()),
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
            if err.code() == E_ACCESSDENIED {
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

    fn status(&self, endpoint: Endpoint) -> Result<u32, Error> {
        match &self.transport {
            Transport::Atk(_) => self.issue([READ, 8, endpoint as u32, 0]),
            Transport::Wmi(wmnb) => wmnb.status(endpoint),
        }
    }

    fn read(&self, endpoint: Endpoint) -> Result<Option<bool>, Error> {
        decode(self.status(endpoint)?)
    }

    pub fn gpu_status(&self) -> GpuStatus {
        GpuStatus {
            eco: self.read(Endpoint::Eco),
            mux: self.read(Endpoint::Mux),
        }
    }

    pub fn external_gpu(&self) -> Result<bool, Error> {
        Ok(self.xg_connected()? == Some(true) || self.read(Endpoint::XgEnabled)? == Some(true))
    }

    pub fn xg_connected(&self) -> Result<Option<bool>, Error> {
        self.read(Endpoint::XgConnected)
    }

    pub fn apply(&self, change: Change, deadline: std::time::Instant) -> Result<(), Error> {
        self.devs(Devs::Graphics(change), deadline)
    }

    fn devs(&self, change: Devs, deadline: std::time::Instant) -> Result<(), Error> {
        if !self.writable {
            return Err(Error::Denied);
        }
        if std::time::Instant::now() >= deadline {
            return Err(Error::Changed);
        }
        let result = match &self.transport {
            Transport::Atk(_) => self.issue(change.request())?,
            Transport::Wmi(wmnb) => wmnb.apply(change, deadline)?,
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
    fn only_an_absent_device_selects_wmi_during_open() {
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
        assert_eq!(decode(0x30001), Ok(Some(true)));
        assert_eq!(decode(0x50000), Ok(Some(false)));
        assert_eq!(decode(0x70001), Ok(Some(true)));
        for n in [1, 0x20000, 0x10002, 0x10101, 0x30002, 0x90001, 0xffff_ffff] {
            assert_eq!(decode(n), Err(Error::InvalidReply));
        }
    }

    #[test]
    fn eco_and_mux_are_independent_but_switching_needs_consistent_flags() {
        let read = |eco, mux| GpuStatus {
            eco: decode(eco),
            mux: decode(mux),
        };
        let eco = read(0x10001, 0x10001);
        let standard = read(0x10000, 0x10001);
        let eco_only = read(0x10001, 0xffff_fffe);
        assert!(!eco.needs_fallback());
        assert!(!eco_only.needs_fallback());
        assert_eq!(
            eco_only.flags(),
            Ok(Flags {
                eco: Some(true),
                hybrid_mux: None
            })
        );
        assert_eq!(read(0x10000, 0).flags().unwrap().eco, Some(false));
        let broken_mux = read(0x10001, 0x10002);
        assert!(broken_mux.flags().is_err());
        assert!(broken_mux.accepts(eco));
        assert!(!broken_mux.accepts(standard));
        assert!(!broken_mux.accepts(read(0, 0x10001)));
        assert!(read(0, 0).accepts(eco_only));
        assert!(!read(0, 0).accepts(read(0, 0)));
        assert!(!read(0x10001, 0x10000).accepts(eco));
        assert!(
            !GpuStatus {
                eco: Err(Error::Denied),
                ..standard
            }
            .accepts(eco)
        );
    }

    #[test]
    fn empty_atk_response_keeps_an_asserted_wmi_mode_for_display_only() {
        let empty = GpuStatus {
            eco: Ok(None),
            mux: Ok(None),
        };
        let eco = GpuStatus {
            eco: Ok(Some(true)),
            mux: Err(Error::Unavailable),
        };
        let discrete = GpuStatus {
            eco: Err(Error::InvalidReply),
            mux: Ok(Some(false)),
        };
        for partial in [eco, discrete] {
            assert!(empty.accepts(partial));
            assert!(partial.flags().is_err());
        }
        assert!(!empty.accepts(GpuStatus {
            eco: Ok(Some(false)),
            ..eco
        }));
        assert!(!empty.accepts(GpuStatus {
            mux: Ok(Some(true)),
            ..discrete
        }));
        assert!(!eco.accepts(discrete));
        assert!(!discrete.accepts(eco));
    }

    #[test]
    fn commands_have_fixed_endpoints_and_distinct_polarity() {
        let request = |change| Devs::Graphics(change).request();
        assert_eq!(request(Change::Eco(true)), [0x53564544, 8, 0x90020, 1]);
        assert_eq!(request(Change::Eco(false))[3], 0);
        assert_eq!(
            request(Change::HybridMux(false)),
            [0x53564544, 8, 0x90016, 0]
        );
        assert_eq!(request(Change::HybridMux(true))[3], 1);
    }
}
