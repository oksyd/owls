//! Linux backlight ABI. Never select a controller by enumeration order.
//! https://docs.kernel.org/gpu/backlight.html
use super::{Linux, basename, read};
use rustix::fs::{Access, OFlags, access};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[derive(Clone, PartialEq)]
pub(crate) struct Panel {
    path: PathBuf,
    node: (u64, u64),
    driver: PathBuf,
    maximum: u32,
    requested: u32,
    actual: u32,
    pub name: String,
    pub writable: bool,
}

fn scalar(path: &Path) -> Option<u32> {
    fs::symlink_metadata(path).ok()?.is_file().then_some(())?;
    read(path)?.parse().ok()
}

fn binding(sys: &Path, dir: &Path, name: &str, kind: &str) -> Option<PathBuf> {
    let (bus, drivers): (&str, &[&str]) = match (name, kind) {
        ("intel_backlight", "raw") => ("pci", &["i915", "xe"]),
        (v, "raw")
            if v.strip_prefix("amdgpu_bl")
                .is_some_and(|n| n.parse::<u8>().is_ok()) =>
        {
            ("pci", &["amdgpu"])
        }
        (v, "raw")
            if v.strip_prefix("nvidia_")
                .is_some_and(|n| n.parse::<u8>().is_ok()) =>
        {
            ("pci", &["nvidia"])
        }
        ("nvidia_wmi_ec_backlight", "firmware" | "platform") => {
            ("wmi", &["nvidia-wmi-ec-backlight"])
        }
        ("thinkpad_screen", "platform" | "firmware") => ("platform", &["thinkpad_acpi"]),
        (v, "firmware")
            if v.strip_prefix("acpi_video")
                .is_some_and(|n| n.parse::<u8>().is_ok()) =>
        {
            ("acpi", &["video"])
        }
        _ => return None,
    };
    // A GPU connector may sit several levels under its bound PCI device.
    let parent = dir.join("device").canonicalize().ok()?;
    let devices = sys.join("devices");
    if !dir.starts_with(&devices) || !parent.starts_with(&devices) || !dir.starts_with(&parent) {
        return None;
    }
    let bound = parent
        .ancestors()
        .take_while(|p| p.starts_with(&devices))
        .find_map(|path| path.join("driver").canonicalize().ok())?;
    drivers
        .iter()
        .any(|d| bound == sys.join("bus").join(bus).join("drivers").join(d))
        .then_some(bound)
}

impl Panel {
    pub fn probe(kernel: &Linux) -> Option<Self> {
        let sys = kernel.root.join("sys");
        let mut names = fs::read_dir(sys.join("class/backlight")).ok()?;
        let entry = names.next()?.ok()?;
        if names.next().is_some() {
            return None;
        }
        let dir = entry.path().canonicalize().ok()?;
        let name = entry.file_name().into_string().ok()?;
        if basename(&dir)? != name || !dir.starts_with(sys.join("devices")) {
            return None;
        }
        let driver = binding(&sys, &dir, &name, &read(dir.join("type"))?)?;
        let maximum = scalar(&dir.join("max_brightness"))?;
        let path = dir.join("brightness");
        let requested = scalar(&path)?;
        let actual = scalar(&dir.join("actual_brightness"))?;
        if maximum == 0 || actual > maximum || requested > maximum {
            return None;
        }
        let meta = fs::symlink_metadata(&path).ok()?;
        let writable = meta.mode() & 0o222 != 0
            && access(&path, Access::WRITE_OK).is_ok()
            && scalar(&dir.join("bl_power")) == Some(0)
            && actual == requested;
        Some(Self {
            node: (meta.dev(), meta.ino()),
            name,
            path,
            driver,
            maximum,
            requested,
            actual,
            writable,
        })
    }

    fn percent(&self, level: u32) -> u32 {
        let max = u64::from(self.maximum);
        ((u64::from(level) * 100 + max / 2) / max) as u32
    }

    pub fn current(&self) -> u32 {
        self.percent(self.actual)
    }

    fn raw(&self, pct: u32) -> Option<u32> {
        if !(1..=100).contains(&pct) {
            return None;
        }
        let raw = ((u64::from(pct) * u64::from(self.maximum) + 50) / 100) as u32;
        (raw > 0 && self.percent(raw) == pct).then_some(raw)
    }
    pub fn choices(&self) -> Vec<String> {
        (1..=100)
            .filter(|v| self.raw(*v).is_some())
            .map(|v| v.to_string())
            .collect()
    }

    pub fn set(&self, kernel: &Linux, pct: u32) -> io::Result<()> {
        let target = self.raw(pct).ok_or(io::ErrorKind::InvalidInput)?;
        if !self.writable {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut file = fs::OpenOptions::new()
            .write(true)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32)
            .open(&self.path)?;
        let meta = file.metadata()?;
        if (meta.dev(), meta.ino()) != self.node || Self::probe(kernel).as_ref() != Some(self) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let value = format!("{target}\n");
        if file.write(value.as_bytes())? != value.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        for _ in 0..5 {
            let next = Self::probe(kernel).ok_or(io::ErrorKind::InvalidData)?;
            if next.node != self.node
                || next.driver != self.driver
                || next.requested != target
                || next.maximum != self.maximum
            {
                break;
            }
            if next.actual == target && next.current() == pct {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Err(io::ErrorKind::InvalidData.into())
    }
}
