//! ROG laptop keyboard reports. See Linux drivers/hid/hid-asus.c and
//! G-Helper app/USB/{AsusHid,Aura}.cs. Probe descriptors without sending
//! any initialization or lighting commands. Never broadcast to peripherals.
use super::Error;
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::{
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
                CM_Get_Device_Interface_ListW, CR_SUCCESS,
            },
            HumanInterfaceDevice::*,
        },
        Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE},
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
            WriteFile,
        },
    },
    core::{Owned, PCWSTR},
};

const BRIGHTNESS: u8 = 0x5a;
const AURA: u8 = 0x5d;
const PRODUCTS: &[u16] = &[0x1866, 0x1869, 0x19b6, 0x1a30];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    Brightness,
    Color,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keyboard {
    path: Vec<u16>,
    product: u16,
    version: u16,
    report: Report,
    length: u16,
}

fn paths() -> Option<Vec<u16>> {
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    let mut len = 0;
    // SAFETY: the HID class GUID is returned by value. The size is in WCHARs.
    let class = unsafe { HidD_GetHidGuid() };
    // SAFETY: valid local output and GUID for a present interface list.
    if unsafe { CM_Get_Device_Interface_List_SizeW(&mut len, &class, None, flags) } != CR_SUCCESS
        || !(2..=65536).contains(&len)
    {
        return None;
    }
    let mut paths = vec![0; len as usize];
    // SAFETY: capacity is obtained from the initialized UTF-16 slice.
    let status = unsafe { CM_Get_Device_Interface_ListW(&class, None, &mut paths, flags) };
    (status == CR_SUCCESS).then_some(paths)
}

fn open(path: &[u16], write: bool) -> Option<Owned<HANDLE>> {
    if path.last() != Some(&0) {
        return None;
    }
    let access = if write {
        (GENERIC_READ | GENERIC_WRITE).0
    } else {
        0
    };
    // SAFETY: the path comes from the local CM list and includes its NUL.
    // Each successful synchronous open yields a distinct owned handle.
    unsafe {
        let handle = CreateFileW(
            PCWSTR(path.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()?;
        Some(Owned::new(handle))
    }
}

fn report_length(data: PHIDP_PREPARSED_DATA, report: Report) -> Option<u16> {
    let mut caps = HIDP_CAPS::default();
    // SAFETY: the caller keeps the preparsed data alive throughout the query.
    if unsafe { HidP_GetCaps(data, &mut caps) } != HIDP_STATUS_SUCCESS || caps.UsagePage < 0xff00 {
        return None;
    }
    let (kind, id, min, length) = match report {
        Report::Brightness => (HidP_Feature, BRIGHTNESS, 5, caps.FeatureReportByteLength),
        Report::Color => (HidP_Output, AURA, 17, caps.OutputReportByteLength),
    };
    if !(min..=256).contains(&length) {
        return None;
    }
    // SAFETY: the parser validates this report ID and type against the
    // descriptor, initializing a local buffer without sending it to the HID.
    let mut buffer = vec![0; length.into()];
    let status = unsafe { HidP_InitializeReportForID(kind, id, data, &mut buffer) };
    (status == HIDP_STATUS_SUCCESS && buffer[0] == id).then_some(length)
}

fn inspect(handle: HANDLE, path: &[u16], report: Report) -> Option<Keyboard> {
    let mut attributes = HIDD_ATTRIBUTES {
        Size: size_of::<HIDD_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    // SAFETY: live handle and initialized output with Size set.
    if !unsafe { HidD_GetAttributes(handle, &mut attributes) }
        || attributes.VendorID != 0x0b05
        || !PRODUCTS.contains(&attributes.ProductID)
    {
        return None;
    }
    let mut data = PHIDP_PREPARSED_DATA::default();
    // SAFETY: HID allocates the returned data on success.
    if !unsafe { HidD_GetPreparsedData(handle, &mut data) } {
        return None;
    }
    let length = report_length(data, report);
    // SAFETY: free this successful allocation exactly once, after parsing.
    unsafe { HidD_FreePreparsedData(data) };
    Some(Keyboard {
        path: path.to_vec(),
        product: attributes.ProductID,
        version: attributes.VersionNumber,
        report,
        length: length?,
    })
}

fn candidate(path: &[u16]) -> bool {
    let name = String::from_utf16_lossy(path).to_ascii_lowercase();
    name.strip_prefix(r"\\?\hid#vid_0b05&pid_")
        .and_then(|s| s.get(..4))
        .and_then(|s| u16::from_str_radix(s, 16).ok())
        .is_some_and(|id| PRODUCTS.contains(&id))
}

impl Keyboard {
    pub fn detect(report: Report) -> Option<Self> {
        let list = paths()?;
        let mut found = None;
        for path in list
            .split_inclusive(|&c| c == 0)
            .take_while(|p| p.len() > 1)
            .filter(|p| candidate(p))
        {
            let handle = open(path, false)?;
            if let Some(keyboard) = inspect(*handle, path, report)
                && found.replace(keyboard).is_some()
            {
                return None;
            }
        }
        found
    }

    fn writable(&self, report: Report, started: Instant) -> Result<Owned<HANDLE>, Error> {
        if self.report != report || Self::detect(report).as_ref() != Some(self) {
            return Err(Error::Changed);
        }
        let file = open(&self.path, true).ok_or(Error::Denied)?;
        if inspect(*file, &self.path, report).as_ref() != Some(self)
            || started.elapsed() >= Duration::from_secs(1)
        {
            return Err(Error::Changed);
        }
        Ok(file)
    }

    pub fn brightness(&self, level: u8, started: Instant) -> Result<(), Error> {
        if level > 3 {
            return Err(Error::Rejected);
        }
        let file = self.writable(Report::Brightness, started)?;
        let mut bytes = vec![0; self.length.into()];
        bytes[..5].copy_from_slice(&[BRIGHTNESS, 0xba, 0xc5, 0xc4, level]);
        // SAFETY: padded to the feature length of this revalidated handle.
        if !unsafe { HidD_SetFeature(*file, bytes.as_ptr().cast(), self.length.into()) } {
            return Err(Error::Rejected);
        }
        Ok(())
    }

    pub fn color(&self, rgb: [u8; 3], started: Instant) -> Result<(), Error> {
        let file = self.writable(Report::Color, started)?;
        for packet in color_packets(rgb) {
            let mut bytes = vec![0; self.length.into()];
            bytes[..packet.len()].copy_from_slice(&packet);
            let mut count = 0;
            // SAFETY: synchronous output, buffer padded to the descriptor's
            // output length. Never retry or replay a partially sent sequence.
            unsafe { WriteFile(*file, Some(&bytes), Some(&mut count), None) }
                .map_err(|_| Error::InvalidReply)?;
            if count != u32::from(self.length) {
                return Err(Error::InvalidReply);
            }
        }
        Ok(())
    }
}

fn color_packets([r, g, b]: [u8; 3]) -> [[u8; 17]; 3] {
    let mut packets = [[0; 17]; 3];
    packets[0][..13].copy_from_slice(&[AURA, 0xb3, 0, 0, r, g, b, 0xeb, 0, 0, r, g, b]);
    packets[1][..2].copy_from_slice(&[AURA, 0xb5]);
    packets[2][..2].copy_from_slice(&[AURA, 0xb4]);
    packets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_external_accessories_and_non_asus_interfaces() {
        let accepts = |id: &str| {
            candidate(
                &format!(r"\\?\HID#{id}&MI_02#...")
                    .encode_utf16()
                    .collect::<Vec<_>>(),
            )
        };
        assert!(accepts("VID_0B05&PID_19B6"));
        assert!(!accepts("VID_0B05&PID_18C6"));
        assert!(!accepts("VID_1234&PID_1866"));
    }

    #[test]
    fn static_color_is_followed_by_set_then_apply() {
        let [color, set, apply] = color_packets([10, 20, 30]);
        assert_eq!(&color[..7], &[0x5d, 0xb3, 0, 0, 10, 20, 30]);
        assert_eq!(&set[..2], &[0x5d, 0xb5]);
        assert_eq!(&apply[..2], &[0x5d, 0xb4]);
    }
}
