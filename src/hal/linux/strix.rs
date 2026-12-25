//! Read-only motherboard hwmon policy. The kernel owns all hardware access.
use super::{Input, Monitor, database::Family, read};
use std::{
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, OnceLock},
};

/// Check the bound driver as well as the hwmon name. A similarly named
/// laptop interface or an out-of-tree ASUS alias does not grant access.
pub(super) fn verified(root: &Path, dir: &Path, name: &str, family: Family) -> Option<PathBuf> {
    let driver = match family {
        Family::Ec if name == "asusec" => "platform/drivers/asus-ec-sensors",
        Family::Wmi if name == "asus_wmi_sensors" => "wmi/drivers/asus_wmi_sensors",
        Family::Nuvoton if name.starts_with("nct") => "platform/drivers/nct6775",
        Family::Ite if name.starts_with("it") => "platform/drivers/it87",
        _ => return None,
    };
    let dir = dir.canonicalize().ok()?;
    let parent = dir.join("device").canonicalize().ok()?;
    (parent.starts_with(root.join("sys/devices"))
        && dir.parent()? == parent.join("hwmon")
        && parent.join("driver").canonicalize().ok()? == root.join("sys/bus").join(driver)
        && read(dir.join("name")).as_deref() == Some(name))
    .then_some(dir)
}

fn attribute(path: &Path) -> io::Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(m) if m.is_file() => fs::read_to_string(path).map(Some),
        Ok(_) => Err(io::ErrorKind::InvalidData.into()),
        Err(e) => Err(e),
    }
}

pub(super) fn label(dir: &Path, channel: &str) -> Option<String> {
    let raw = attribute(&dir.join(format!("{channel}_label"))).ok()??;
    let text = raw.trim();
    (!text.is_empty() && text.len() <= 128 && !text.contains(char::is_control))
        .then(|| text.to_owned())
}

pub(super) fn value(
    dir: &Path,
    channel: &str,
    kind: Input,
    family: Family,
    label: Option<&str>,
) -> io::Result<Option<i64>> {
    // A present but malformed status flag cannot vouch for the measurement.
    for (suffix, expected) in [("fault", "0"), ("enable", "1")] {
        if attribute(&dir.join(format!("{channel}_{suffix}")))?
            .is_some_and(|s| s.trim() != expected)
        {
            return Ok(None);
        }
    }
    let raw = attribute(&dir.join(format!("{channel}_input")))?
        .and_then(|s| s.trim().parse::<i64>().ok());
    Ok(raw.filter(|&n| match kind {
        // Signed temperature registers can use their end points to indicate
        // an open probe. Older versions of drivers/hwmon/asus-ec-sensors.c
        // may expose blank external sensors instead of returning ENODATA.
        Input::Temperature => {
            (-127_999..127_000).contains(&n)
                && !(family == Family::Ec
                    && matches!(n, -62_000 | -60_000 | -40_000)
                    && label.is_some_and(|s| {
                        ["T_Sensor", "Water_", "Extra_"]
                            .iter()
                            .any(|p| s.starts_with(p))
                    }))
        }
        // A stationary fan is valid. An all-ones tachometer is not.
        Input::Fan | Input::Voltage => (0..i64::from(u16::MAX)).contains(&n),
        Input::Current => (0..i64::from(u16::MAX) * 1_000).contains(&n) && n != 65_535,
        Input::Power => (0..i64::from(u32::MAX)).contains(&n),
    }))
}

/// docs.kernel.org/hwmon/asus_wmi_sensors.html warns that polling can
/// stop fans on some BIOS versions. Never refresh a legacy WMI sample.
/// The driver's read_string returns an already registered sensor name.
#[derive(Default)]
pub(crate) struct Legacy(Option<Arc<OnceLock<Capture>>>);

struct Capture {
    generation: (u64, u64),
    chip: Monitor,
}

impl Legacy {
    pub(crate) fn configured() -> Self {
        static CACHE: LazyLock<Arc<OnceLock<Capture>>> = LazyLock::new(Default::default);
        Self(
            (std::env::var("OWLS_ASUS_WMI_SENSORS").as_deref() == Ok("1"))
                .then(|| Arc::clone(&CACHE)),
        )
    }

    #[cfg(test)]
    pub(crate) fn fixture() -> Self {
        Self(Some(Default::default()))
    }

    pub(super) fn capture(
        &self,
        dir: &Path,
        id: &str,
        timestamp: u64,
        sample: impl FnOnce(bool) -> Monitor,
    ) -> Option<Monitor> {
        let Some(cache) = &self.0 else {
            return Some(sample(false));
        };
        let generation = || {
            let meta = fs::metadata(dir).ok()?;
            Some((meta.dev(), meta.ino()))
        };
        let key = generation()?;
        let entry = cache.get_or_init(|| {
            let mut chip = sample(true);
            chip.timestamp = timestamp;
            Capture {
                generation: key,
                chip,
            }
        });
        // A reloaded driver must not inherit the old device's readings or
        // trigger another acquisition in this process.
        (entry.generation == key
            && entry.chip.id == id
            && generation() == Some(key)
            && read(dir.join("name")).as_deref() == Some("asus_wmi_sensors"))
        .then(|| entry.chip.clone())
    }
}
