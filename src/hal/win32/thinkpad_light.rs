//! Fixed ThinkPad keyboard lighting methods only. Model/signature references:
//! https://github.com/4piu/thinkpad-kbd-light
//! https://github.com/r00bertos1/lenovo-backlight-controller/blob/main/devices.json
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Model {
    Carbon6,
    T16Gen2,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Unavailable,
    Changed,
    Uncertain,
}

impl Model {
    pub fn identify(model: &str) -> Option<Self> {
        let (family, mtm) = model.strip_suffix(')')?.rsplit_once(" (")?;
        match family.to_ascii_lowercase().as_str() {
            "thinkpad x1 carbon 6th" | "thinkpad x1 carbon 6th gen" if mtm.starts_with("20KG") => {
                Some(Self::Carbon6)
            }
            "thinkpad t16 gen 2" if !mtm.is_empty() => Some(Self::T16Gen2),
            _ => None,
        }
    }

    fn level(self, status: u32) -> Option<u32> {
        let base = match self {
            Self::Carbon6 => 0x0005_0200,
            Self::T16Gen2 => 0x0025_0200,
        };
        status.checked_sub(base).filter(|v| *v <= 2)
    }

    pub fn read(self, writable: bool) -> Result<u32, Error> {
        self.query(*open(writable)?)
    }

    fn query(self, handle: HANDLE) -> Result<u32, Error> {
        let input = 0u32;
        let mut output = 0u32;
        let mut size = 0;
        // SAFETY: documented here as MLCG. The two verified driver variants
        // take either one zero DWORD or no input and return exactly one DWORD.
        unsafe {
            DeviceIoControl(
                handle,
                0x0022_2680,
                Some(std::ptr::from_ref(&input).cast()),
                if self == Self::Carbon6 { 4 } else { 0 },
                Some(std::ptr::from_mut(&mut output).cast()),
                4,
                Some(&mut size),
                None,
            )
        }
        .map_err(|_| Error::Unavailable)?;
        if size != 4 {
            return Err(Error::Unavailable);
        }
        self.level(output).ok_or(Error::Unavailable)
    }

    pub fn apply(self, previous: u32, level: u32) -> Result<(), Error> {
        if level > 2 {
            return Err(Error::Unavailable);
        }
        let handle = open(true)?;
        if self.query(*handle)? != previous {
            return Err(Error::Changed);
        }
        let mut reply = 0u32;
        let mut size = 0;
        // SAFETY: MLCS accepts only a fixed brightness index. The handle
        // is synchronous, and each DWORD remains valid for the entire call.
        unsafe {
            DeviceIoControl(
                *handle,
                0x0022_2684,
                Some(std::ptr::from_ref(&level).cast()),
                4,
                Some(std::ptr::from_mut(&mut reply).cast()),
                4,
                Some(&mut size),
                None,
            )
        }
        .map_err(|_| Error::Uncertain)?;
        if self.query(*handle) != Ok(level) {
            return Err(Error::Uncertain);
        }
        Ok(())
    }
}

fn open(write: bool) -> Result<Owned<HANDLE>, Error> {
    let access = if write {
        GENERIC_READ | GENERIC_WRITE
    } else {
        GENERIC_READ
    };
    // SAFETY: fixed PnP driver path and no asynchronous I/O. Never install,
    // start, stop or reconfigure the kernel driver.
    unsafe {
        let raw = CreateFileW(
            w!(r"\\.\IBMPMDRV"),
            access.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .map_err(|_| Error::Unavailable)?;
        Ok(Owned::new(raw))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_matching_machine_type_and_exact_response_signature() {
        assert_eq!(
            Model::identify("ThinkPad X1 Carbon 6th (20KG0000)"),
            Some(Model::Carbon6)
        );
        assert_eq!(Model::identify("ThinkPad X1 Carbon 6th (20KH0000)"), None);
        assert_eq!(
            Model::identify("ThinkPad T16 Gen 2 (21HH0000)"),
            Some(Model::T16Gen2)
        );
        assert_eq!(Model::identify("ThinkPad T16 Gen 3 (21HH0000)"), None);
        for i in 0..=2 {
            assert_eq!(Model::Carbon6.level(0x50200 + i), Some(i));
            assert_eq!(Model::T16Gen2.level(0x250200 + i), Some(i));
        }
        for invalid in [0, 1, 0x50203, 0x250201, u32::MAX] {
            assert_eq!(Model::Carbon6.level(invalid), None);
        }
    }
}
