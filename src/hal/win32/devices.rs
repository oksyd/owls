//! Device Manager inventory via SetupAPI. Enumeration never opens a GPU,
//! calls a driver extension, or infers a control protocol from a model name.
use super::{fingerprint, text};
use windows::{
    Win32::{
        Devices::{DeviceAndDriverInstallation::*, Properties::*},
        Foundation::DEVPROPKEY,
        System::Registry::{KEY_QUERY_VALUE, RRF_RT_REG_QWORD, RegGetValueW},
    },
    core::{GUID, Owned, w},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Started,
    MissingDriver,
    NotStarted,
    Unknown,
}

pub struct Device {
    pub key: String,
    pub pci: Option<(u32, u32)>,
    pub vram_bytes: Option<u64>,
    pub name: String,
    pub manufacturer: String,
    pub version: String,
    pub state: State,
}

// Only use a driver-provided 64-bit count for this exact PnP instance.
// Win32_VideoController.AdapterRAM is limited to 32 bits. DXCore must
// remain on demand because enumerating adapters can wake a sleeping GPU.
fn vram(set: HDEVINFO, item: &SP_DEVINFO_DATA) -> Option<u64> {
    let mut bytes = 0_u64;
    let mut len = size_of::<u64>() as u32;
    // SAFETY: item belongs to the live device set. Owned closes the read-only
    // key. The output buffer and byte count stay valid until the query returns.
    unsafe {
        let key = Owned::new(
            SetupDiOpenDevRegKey(
                set,
                item,
                DICS_FLAG_GLOBAL.0,
                0,
                DIREG_DRV,
                KEY_QUERY_VALUE.0,
            )
            .ok()?,
        );
        RegGetValueW(
            *key,
            None,
            w!("HardwareInformation.qwMemorySize"),
            RRF_RT_REG_QWORD,
            None,
            Some((&raw mut bytes).cast()),
            Some(&mut len),
        )
        .ok()
        .ok()?;
    }
    (len == size_of::<u64>() as u32 && (1..=1 << 40).contains(&bytes)).then_some(bytes)
}

// Match the DXCore hardware ID to the same PnP instance used for monitoring.
// A duplicate pair cannot be used to decide which adapter owns an output.
fn pci_id(instance: &str) -> Option<(u32, u32)> {
    let (_, ids) = instance.split_once(r"PCI\VEN_")?;
    let (vendor, rest) = ids.split_once("&DEV_")?;
    let device = rest.split(['&', '\\']).next()?;
    (vendor.len() == 4 && device.len() == 4).then_some((
        u32::from_str_radix(vendor, 16).ok()?,
        u32::from_str_radix(device, 16).ok()?,
    ))
}

fn state(node: u32) -> State {
    let mut flags = CM_DEVNODE_STATUS_FLAGS::default();
    let mut problem = CM_PROB::default();
    // SAFETY: the device instance comes from the current setup information
    // set and both output variables have their documented types.
    if unsafe { CM_Get_DevNode_Status(&mut flags, &mut problem, node, 0) } != CR_SUCCESS {
        State::Unknown
    } else if flags.contains(DN_HAS_PROBLEM) && problem == CM_PROB_FAILED_INSTALL {
        State::MissingDriver
    } else if !flags.contains(DN_HAS_PROBLEM) && flags.contains(DN_STARTED) {
        State::Started
    } else {
        State::NotStarted
    }
}

fn field(set: HDEVINFO, item: &SP_DEVINFO_DATA, key: DEVPROPKEY) -> Option<String> {
    let mut buffer = [0u8; 1024];
    let mut size = 0;
    let mut kind = DEVPROPTYPE::default();
    // SAFETY: the buffer is a bounded byte slice and both out-parameters
    // are valid until the synchronous SetupAPI call returns.
    unsafe {
        SetupDiGetDevicePropertyW(
            set,
            item,
            &key,
            &mut kind,
            Some(&mut buffer),
            Some(&mut size),
            0,
        )
    }
    .ok()?;
    if kind != DEVPROP_TYPE_STRING || size % 2 != 0 {
        return None;
    }
    let wide = buffer
        .get(..size as usize)?
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect::<Vec<_>>();
    text(&wide)
}

pub(crate) fn asus_sci(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "asus system control interface"
        || name
            .strip_prefix("asus system control interface v")
            .is_some_and(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()))
}

// Vendor-documented System devices. A missing or localized label by
// itself does not prove a missing driver.
fn management_device(name: &str) -> bool {
    name.eq_ignore_ascii_case("Lenovo PM Device")
        || name.eq_ignore_ascii_case("Lenovo Power and Battery")
        || asus_sci(name)
}

fn scan(class: GUID) -> Vec<Device> {
    let mut devices = Vec::new();
    // SAFETY: this is a local, read-only enumeration of a fixed setup class.
    // The owned handle releases the device information set on every return.
    let Ok(set) = (unsafe { SetupDiGetClassDevsW(Some(&class), None, None, DIGCF_PRESENT) }) else {
        return devices;
    };
    // SAFETY: the successful SetupAPI call transferred ownership to us.
    let set = unsafe { Owned::new(set) };
    for index in 0..1024 {
        let mut item = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: item is initialized, including the requested cbSize field.
        if unsafe { SetupDiEnumDeviceInfo(*set, index, &mut item) }.is_err() {
            break;
        }
        let Some(name) = [DEVPKEY_Device_FriendlyName, DEVPKEY_Device_DeviceDesc]
            .into_iter()
            .filter_map(|key| field(*set, &item, key))
            .find(|name| class == GUID_DEVCLASS_DISPLAY || management_device(name))
        else {
            continue;
        };
        let mut instance = [0u16; 256];
        // SAFETY: the wrapper passes the slice length in WCHARs.
        if unsafe { SetupDiGetDeviceInstanceIdW(*set, &item, Some(&mut instance), None) }.is_err() {
            continue;
        }
        let Some(id) = text(&instance) else { continue };
        // Exclude remote desktop, software and indirect display adapters.
        if class == GUID_DEVCLASS_DISPLAY && !id.starts_with("PCI\\") {
            continue;
        }
        let Some(key) = fingerprint(&id) else {
            continue;
        };
        let status = state(item.DevInst);
        devices.push(Device {
            key,
            pci: pci_id(&id),
            vram_bytes: if class == GUID_DEVCLASS_DISPLAY && status == State::Started {
                vram(*set, &item)
            } else {
                None
            },
            name,
            manufacturer: field(*set, &item, DEVPKEY_Device_Manufacturer).unwrap_or_default(),
            version: field(*set, &item, DEVPKEY_Device_DriverVersion).unwrap_or_default(),
            state: status,
        });
    }
    devices.sort_by(|a, b| a.key.cmp(&b.key));
    devices
}

pub fn graphics() -> Vec<Device> {
    scan(GUID_DEVCLASS_DISPLAY)
}

pub fn management() -> Vec<Device> {
    scan(GUID_DEVCLASS_SYSTEM)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_documented_management_device_names() {
        assert!(asus_sci("ASUS System Control Interface"));
        assert!(asus_sci("ASUS System Control Interface v3"));
        assert!(!asus_sci("ASUS System Control Interface V3 extension"));
        assert!(management_device("ASUS System Control Interface V3"));
        assert!(management_device("Lenovo PM Device"));
        assert!(management_device("Lenovo Power and Battery"));
        assert!(!management_device("Lenovo PM Device extension"));
        assert!(!management_device("ASUS System Control Interface Virtual"));
        assert!(!management_device("ROG Zephyrus"));
    }

    #[test]
    fn match_pci_ids_without_exposing_instance_paths() {
        assert_eq!(
            pci_id(r"PCI\VEN_10DE&DEV_28A0&SUBSYS_00000000\abc"),
            Some((0x10de, 0x28a0))
        );
        assert_eq!(pci_id(r"PCI\VEN_1234&DEV_12345"), None);
        assert_eq!(pci_id(r"ROOT\DISPLAY\0000"), None);
    }
}
