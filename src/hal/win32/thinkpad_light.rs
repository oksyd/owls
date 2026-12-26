//! Fixed ThinkPad keyboard lighting methods only. Model/signature references:
//! https://github.com/4piu/thinkpad-kbd-light
//! https://github.com/r00bertos1/lenovo-backlight-controller/blob/main/devices.json
use super::lenovo::pm_device;
use windows::Win32::{Foundation::HANDLE, System::IO::DeviceIoControl};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Model {
    signature: u32,
    input_size: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Unavailable,
    Changed,
    Uncertain,
}

const LEGACY: u32 = 0x0005_0200;
const EXTENDED: u32 = 0x0025_0200;

impl Model {
    fn request(name: &str) -> Option<(u32, Option<u32>)> {
        let name = name.to_ascii_lowercase();
        let family = name.strip_prefix("thinkpad ")?;
        if family.trim().is_empty() {
            return None;
        }
        match family.strip_suffix(')').and_then(|s| s.rsplit_once(" (")) {
            Some(("x1 carbon 6th" | "x1 carbon 6th gen", mtm)) if mtm.starts_with("20kg") => {
                Some((4, Some(LEGACY)))
            }
            Some(("t16 gen 2", _)) => Some((0, Some(EXTENDED))),
            // The generic variant takes no input. Bind the response signature
            // at probe time and require the same one before and after MLCS.
            _ => Some((0, None)),
        }
    }

    fn decode(status: u32, expected: Option<u32>) -> Option<(u32, u32)> {
        let signature = status & !0xff;
        let level = status & 0xff;
        (matches!(signature, LEGACY | EXTENDED)
            && expected.is_none_or(|v| v == signature)
            && level <= 2)
            .then_some((signature, level))
    }

    pub fn read(name: &str, writable: bool) -> Result<(Self, u32), Error> {
        let (input_size, expected) = Self::request(name).ok_or(Error::Unavailable)?;
        let handle = pm_device(writable).map_err(|_| Error::Unavailable)?;
        let status = Self::query(*handle, input_size)?;
        let (signature, level) = Self::decode(status, expected).ok_or(Error::Unavailable)?;
        Ok((
            Self {
                signature,
                input_size,
            },
            level,
        ))
    }

    fn query(handle: HANDLE, input_size: u32) -> Result<u32, Error> {
        let input = 0u32;
        let mut output = 0u32;
        let mut size = 0;
        // SAFETY: MLCG takes either one zero DWORD or no input and
        // returns exactly one DWORD. Both buffers live through the call.
        unsafe {
            DeviceIoControl(
                handle,
                0x0022_2680,
                (input_size == 4).then_some(std::ptr::from_ref(&input).cast()),
                input_size,
                Some(std::ptr::from_mut(&mut output).cast()),
                4,
                Some(&mut size),
                None,
            )
        }
        .map_err(|_| Error::Unavailable)?;
        (size == 4).then_some(output).ok_or(Error::Unavailable)
    }

    pub fn apply(self, previous: u32, level: u32) -> Result<(), Error> {
        if level > 2 {
            return Err(Error::Unavailable);
        }
        let handle = pm_device(true).map_err(|_| Error::Unavailable)?;
        if Self::query(*handle, self.input_size)? != self.signature | previous {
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
        if Self::query(*handle, self.input_size) != Ok(self.signature | level) {
            return Err(Error::Uncertain);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_matching_machine_type_and_exact_response_signature() {
        assert_eq!(
            Model::request("ThinkPad X1 Carbon 6th (20KG0000)"),
            Some((4, Some(LEGACY)))
        );
        assert_eq!(
            Model::request("ThinkPad T16 Gen 2 (21HH0000)"),
            Some((0, Some(EXTENDED)))
        );
        assert_eq!(Model::request("ThinkPad P14s Gen 2"), Some((0, None)));
        assert_eq!(Model::request("IdeaPad 3"), None);
        assert_eq!(Model::request("ThinkPad "), None);
        for signature in [LEGACY, EXTENDED] {
            for level in 0..=2 {
                assert_eq!(
                    Model::decode(signature | level, None),
                    Some((signature, level))
                );
            }
        }
        for invalid in [0, 1, 0x50203, 0x250203, 0x350201, u32::MAX] {
            assert_eq!(Model::decode(invalid, None), None);
        }
        assert_eq!(Model::decode(EXTENDED | 1, Some(LEGACY)), None);
    }
}
