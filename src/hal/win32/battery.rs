//! Per-pack Windows Battery API. Never issue a set-information request.
//! https://learn.microsoft.com/windows/win32/power/enumerating-battery-devices
use super::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash, fingerprint, text};
use std::fmt::Write;
use windows::{
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
            CM_Get_Device_Interface_ListW, CR_BUFFER_SMALL, CR_SUCCESS,
        },
        Foundation::{GENERIC_READ, HANDLE},
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{IO::DeviceIoControl, Power::*},
    },
    core::{Owned, PCWSTR},
};

#[derive(Default)]
pub struct Batteries {
    pub packs: Vec<Pack>,
    // An attached UPS can contribute to GetSystemPowerStatus. Never turn
    // it into a laptop battery when no system pack could be read.
    pub external: bool,
}

pub struct Pack {
    pub id: String,
    pub model: String,
    pub status: &'static str,
    pub percent: Option<f64>,
    pub health: Option<f64>,
    pub cycles: Option<u32>,
    pub design_wh: Option<f64>,
    pub full_wh: Option<f64>,
    pub remaining_wh: Option<f64>,
    pub power_watts: Option<f64>,
    pub volts: Option<f64>,
    pub temperature_celsius: Option<f64>,
}

fn paths() -> Option<Vec<u16>> {
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    for _ in 0..3 {
        let mut len = 0;
        // SAFETY: output receives a UTF-16 unit count for a local MULTI_SZ.
        let status = unsafe {
            CM_Get_Device_Interface_List_SizeW(&mut len, &GUID_DEVICE_BATTERY, None, flags)
        };
        if status != CR_SUCCESS || !(1..=65536).contains(&len) {
            return None;
        }
        let mut list = vec![0; len as usize];
        // SAFETY: the wrapper obtains the capacity from the mutable slice.
        match unsafe { CM_Get_Device_Interface_ListW(&GUID_DEVICE_BATTERY, None, &mut list, flags) }
        {
            CR_SUCCESS => return Some(list),
            CR_BUFFER_SMALL => continue, // hotplug between length and list queries
            _ => return None,
        }
    }
    None
}

// SAFETY: I and O must be the corresponding Win32 plain-data types for a
// battery query. All bit patterns must be valid for O.
unsafe fn query<I, O>(device: HANDLE, code: u32, input: &I, output: &mut O) -> Option<usize> {
    let mut written = 0;
    // SAFETY: the call is synchronous. Both buffers live for the entire
    // call, and neither their type nor the IOCTL is chosen by a caller of IPC.
    unsafe {
        DeviceIoControl(
            device,
            code,
            Some(std::ptr::from_ref(input).cast()),
            size_of::<I>() as u32,
            Some(std::ptr::from_mut(output).cast()),
            size_of::<O>() as u32,
            Some(&mut written),
            None,
        )
    }
    .ok()?;
    (written as usize <= size_of::<O>()).then_some(written as usize)
}

fn info(tag: u32, level: BATTERY_QUERY_INFORMATION_LEVEL) -> BATTERY_QUERY_INFORMATION {
    BATTERY_QUERY_INFORMATION {
        BatteryTag: tag,
        InformationLevel: level,
        AtRate: 0,
    }
}

fn label(device: HANDLE, tag: u32, level: BATTERY_QUERY_INFORMATION_LEVEL) -> Option<String> {
    let mut buf = [0u16; 256];
    // SAFETY: used only for null-terminated WCHAR string information levels.
    let n = unsafe {
        query(
            device,
            IOCTL_BATTERY_QUERY_INFORMATION,
            &info(tag, level),
            &mut buf,
        )
    }?;
    text(&buf[..n / 2])
}

fn read(path: &[u16], batteries: &mut Batteries, recovery: Option<&mut String>) -> Option<Pack> {
    if path.last() != Some(&0) {
        return None;
    }
    let interface = text(path)?;
    // SAFETY: paths are split including the terminating NUL. No overlapped
    // I/O and no write access. The returned handle is exclusively owned.
    let file = unsafe {
        let handle = CreateFileW(
            PCWSTR(path.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()?;
        Owned::new(handle)
    };
    let mut tag = BATTERY_TAG_INVALID;
    // SAFETY: a zero DWORD timeout requests the current tag without waiting.
    let n = unsafe { query(*file, IOCTL_BATTERY_QUERY_TAG, &0u32, &mut tag) }?;
    if n != size_of::<u32>() || tag == BATTERY_TAG_INVALID {
        return None;
    }
    let mut data = BATTERY_INFORMATION::default();
    // SAFETY: BatteryInformation returns one BATTERY_INFORMATION.
    let n = unsafe {
        query(
            *file,
            IOCTL_BATTERY_QUERY_INFORMATION,
            &info(tag, BatteryInformation),
            &mut data,
        )
    }?;
    if n != size_of_val(&data) {
        return None;
    }
    if !system_pack(data.Capabilities) {
        batteries.external = true;
        return None;
    }

    let manufacturer = label(*file, tag, BatteryManufactureName).unwrap_or_default();
    let model = label(*file, tag, BatteryDeviceName).unwrap_or_default();
    let unique = label(*file, tag, BatteryUniqueID).unwrap_or_default();
    let mut temp = 0u32;
    // SAFETY: the temperature query returns one ULONG in tenths of a kelvin.
    let n = unsafe {
        query(
            *file,
            IOCTL_BATTERY_QUERY_INFORMATION,
            &info(tag, BatteryTemperature),
            &mut temp,
        )
    };
    let temperature = (n == Some(size_of::<u32>()) && temp > 0 && temp != u32::MAX)
        .then(|| f64::from(temp) / 10.0 - 273.15);
    // Validate with the same tag last. A pack removed or replaced while
    // reading optional fields cannot contribute a mixed observation.
    let wait = BATTERY_WAIT_STATUS {
        BatteryTag: tag,
        ..Default::default()
    };
    let mut status = BATTERY_STATUS::default();
    // SAFETY: zero timeout, matching BATTERY_WAIT_STATUS / BATTERY_STATUS.
    let n = unsafe { query(*file, IOCTL_BATTERY_QUERY_STATUS, &wait, &mut status) }?;
    if n != size_of_val(&status) {
        return None;
    }
    let material = format!("{interface}\0{unique}");
    let key = if let Some(recovery) = recovery {
        if !identified(&unique) {
            return None;
        }
        // Retain the entire digest for recovery across restarts. Never
        // persist the interface path or the serial-bearing BatteryUniqueID.
        let mut digest = [0u8; 32];
        // SAFETY: the Windows 10 SHA-256 pseudo-handle takes a 32-byte digest.
        unsafe {
            BCryptHash(
                BCRYPT_SHA256_ALG_HANDLE,
                None,
                material.as_bytes(),
                &mut digest,
            )
        }
        .ok()
        .ok()?;
        for b in digest {
            write!(recovery, "{b:02x}").ok()?;
        }
        recovery[..16].to_owned()
    } else {
        fingerprint(&material)?
    };
    let mut pack = decode(data, status);
    pack.id = format!("battery-{key}");
    pack.model = format!("{manufacturer} {model}").trim().to_owned();
    pack.temperature_celsius = temperature;
    Some(pack)
}

fn identified(unique: &str) -> bool {
    unique
        .chars()
        .any(|c| c.is_ascii_alphanumeric() && c != '0')
        && !matches!(
            unique.trim().to_ascii_lowercase().as_str(),
            "unknown"
                | "none"
                | "n/a"
                | "not available"
                | "default string"
                | "to be filled by o.e.m."
        )
}

fn single_path(list: &[u16]) -> Option<&[u16]> {
    let end = list.iter().position(|&c| c == 0)?;
    let remaining = &list[end + 1..];
    (end > 0 && !remaining.is_empty() && remaining.iter().all(|&c| c == 0)).then_some(&list[..=end])
}

// Battery enumeration order does not define firmware slot order. Do not
// assume a primary slot if another interface (including a UPS) is present.
pub(crate) fn primary() -> Option<(Pack, String)> {
    let list = paths()?;
    let mut identity = String::with_capacity(64);
    let pack = read(
        single_path(&list)?,
        &mut Batteries::default(),
        Some(&mut identity),
    )?;
    Some((pack, identity))
}

fn system_pack(caps: u32) -> bool {
    caps & BATTERY_SYSTEM_BATTERY != 0 && caps & BATTERY_IS_SHORT_TERM == 0
}

fn decode(data: BATTERY_INFORMATION, status: BATTERY_STATUS) -> Pack {
    let absolute = data.Capabilities & BATTERY_CAPACITY_RELATIVE == 0;
    let capacity = |n| (n != BATTERY_UNKNOWN_CAPACITY).then_some(f64::from(n));
    let design = capacity(data.DesignedCapacity).filter(|&v| v > 0.0);
    let full = capacity(data.FullChargedCapacity).filter(|&v| v > 0.0);
    let remaining = capacity(status.Capacity);
    let wh = |v: Option<f64>| v.filter(|_| absolute).map(|n| n / 1000.);
    let percent = remaining.zip(full).map(|(a, b)| (100. * a / b).min(100.));
    let power = status.PowerState;
    Pack {
        id: String::new(),
        model: String::new(),
        status: if power & BATTERY_CHARGING != 0 {
            "Charging"
        } else if power & BATTERY_DISCHARGING != 0 {
            "Discharging"
        } else if percent == Some(100.) {
            "Full"
        } else if power & BATTERY_POWER_ON_LINE != 0 {
            "Not charging"
        } else {
            "Unknown"
        },
        percent,
        health: full.zip(design).map(|(f, d)| f * 100. / d),
        cycles: (data.CycleCount != 0 && data.CycleCount != u32::MAX).then_some(data.CycleCount),
        design_wh: wh(design),
        full_wh: wh(full),
        remaining_wh: wh(remaining),
        power_watts: (absolute && status.Rate != BATTERY_UNKNOWN_RATE as i32)
            .then(|| f64::from(status.Rate) / 1000.),
        volts: (status.Voltage != BATTERY_UNKNOWN_VOLTAGE && status.Voltage > 0)
            .then(|| f64::from(status.Voltage) / 1000.),
        temperature_celsius: None,
    }
}

pub fn enumerate() -> Batteries {
    let mut result = Batteries::default();
    if let Some(paths) = paths() {
        for path in paths.split_inclusive(|&c| c == 0).take(16) {
            if path.len() <= 1 {
                break;
            }
            if let Some(pack) = read(path, &mut result, None) {
                result.packs.push(pack);
            }
        }
    }
    result.packs.sort_by(|a, b| a.id.cmp(&b.id));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_requires_exactly_one_interface_and_a_non_placeholder_identity() {
        assert_eq!(single_path(&[65, 0, 0]), Some(&[65, 0][..]));
        for list in [&[0][..], &[65, 0], &[65, 0, 66, 0, 0], &[65], &[]] {
            assert_eq!(single_path(list), None);
        }
        for dummy in ["", "0", "0000", "Unknown", "N/A", "Default String"] {
            assert!(!identified(dummy));
        }
        assert!(identified("1234-SAMPLE"));
    }

    #[test]
    fn ignores_ups_and_never_labels_relative_units_as_wh() {
        assert!(!system_pack(BATTERY_SYSTEM_BATTERY | BATTERY_IS_SHORT_TERM));
        assert!(!system_pack(0));
        assert!(system_pack(BATTERY_SYSTEM_BATTERY));
        let mut data = BATTERY_INFORMATION {
            DesignedCapacity: 80_000,
            FullChargedCapacity: 60_000,
            CycleCount: 100,
            ..Default::default()
        };
        let status = BATTERY_STATUS {
            Capacity: 30_000,
            Rate: -15_000,
            Voltage: 12_450,
            PowerState: BATTERY_DISCHARGING,
        };
        let actual = decode(data, status);
        assert_eq!(actual.percent, Some(50.));
        assert_eq!(actual.health, Some(75.));
        assert_eq!(actual.full_wh, Some(60.));
        assert_eq!(actual.design_wh, Some(80.));
        assert_eq!(actual.remaining_wh, Some(30.));
        assert_eq!(actual.volts, Some(12.45));
        assert_eq!(actual.power_watts, Some(-15.));
        assert_eq!(actual.cycles, Some(100));
        assert_eq!(actual.status, "Discharging");
        data.Capabilities |= BATTERY_CAPACITY_RELATIVE;
        let relative = decode(data, status);
        assert_eq!(relative.percent, actual.percent);
        assert_eq!(relative.health, actual.health);
        assert_eq!(relative.full_wh, None);
        assert_eq!(relative.power_watts, None);
    }

    #[test]
    fn unsupported_values_are_not_measurements() {
        let status = BATTERY_STATUS {
            Capacity: BATTERY_UNKNOWN_CAPACITY,
            Rate: BATTERY_UNKNOWN_RATE as i32,
            Voltage: BATTERY_UNKNOWN_VOLTAGE,
            ..Default::default()
        };
        let pack = decode(BATTERY_INFORMATION::default(), status);
        assert_eq!(pack.percent, None);
        assert_eq!(pack.volts, None);
        assert_eq!(pack.remaining_wh, None);
        assert_eq!(pack.health, None);
        assert_eq!(pack.power_watts, None);
        assert_eq!(pack.cycles, None);
    }
}
