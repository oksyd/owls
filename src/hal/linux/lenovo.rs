//! Documented input-core, psmouse, thinkpad_acpi LED and think-lmi interfaces.
//! Paths are obtained by enumeration. Client-supplied strings never form paths.
mod bios;
mod display;
mod fan;
pub(crate) mod gpu;
pub(crate) mod scroll;
use super::{Linux, basename, files, link, read};
pub(crate) use bios::BiosItem;
pub(crate) use display::Privacy;
pub(crate) use fan::Fan;
use rustix::fs::{Access, OFlags, access};
use std::time::Instant;
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    TrackPoint,
    Touchpad,
    Sensitivity,
    Speed,
    PressToSelect,
    ThinkLight,
}

impl Setting {
    pub fn is_number(self) -> bool {
        matches!(self, Self::Sensitivity | Self::Speed)
    }

    fn inverted(self) -> bool {
        matches!(self, Self::TrackPoint | Self::Touchpad)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Input {
    pub setting: Setting,
    pub driver: String,
    pub current: u8,
    pub permitted: bool,
    pub inode: u64,
    path: PathBuf,
    dev: u64,
}

impl Input {
    fn detect(setting: Setting, driver: &str, path: PathBuf) -> Option<Self> {
        let metadata = fs::symlink_metadata(&path).ok().filter(|m| m.is_file())?;
        let raw = read(&path)?.parse::<u8>().ok()?;
        if !setting.is_number() && raw > 1 {
            return None;
        }
        Some(Self {
            setting,
            driver: driver.into(),
            current: raw ^ u8::from(setting.inverted()),
            permitted: permitted(&path),
            inode: metadata.ino(),
            dev: metadata.dev(),
            path,
        })
    }

    pub fn apply(&self, kernel: &Linux, target: u8) -> io::Result<()> {
        if !self.permitted || (!self.setting.is_number() && target > 1) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        // Recheck hotplug, driver, policy and the other pointer before disabling.
        let inputs = kernel.thinkpad_inputs();
        if !inputs.contains(self) || (target == 0 && !self.can_disable(&inputs)) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let raw = target ^ u8::from(self.setting.inverted());
        send(
            &self.path,
            (self.dev, self.inode),
            &format!("{raw}\n"),
            None,
        )
    }

    pub fn can_disable(&self, inputs: &[Self]) -> bool {
        !self.setting.inverted()
            || inputs.iter().any(|other| {
                other.setting.inverted() && other.setting != self.setting && other.current == 1
            })
    }
}

// All ThinkPad writes use one command and recheck the probed device inode.
fn send(
    path: &Path,
    identity: (u64, u64),
    command: &str,
    deadline: Option<Instant>,
) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .custom_flags(OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    let meta = file.metadata()?;
    if (meta.dev(), meta.ino()) != identity {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    if deadline.is_some_and(|time| Instant::now() >= time) {
        return Err(io::ErrorKind::TimedOut.into());
    }
    if file.write(command.as_bytes())? != command.len() {
        return Err(io::ErrorKind::WriteZero.into());
    }
    Ok(())
}

fn node(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::symlink_metadata(path).ok()?;
    meta.is_file().then(|| (meta.dev(), meta.ino()))
}

fn permitted(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.mode() & 0o222 != 0)
        && access(path, Access::WRITE_OK).is_ok()
}

fn internal_pointer(dir: &Path) -> Option<(Setting, String)> {
    let bus = read(dir.join("id/bustype"))?;
    let driver = link(&dir.join("device/driver"))?;
    // Ignore USB/Bluetooth keyboards with pointing features and external mice.
    if !matches!(
        (bus.as_str(), driver.as_str()),
        ("0011", "psmouse")
            | (
                "0018" | "001c",
                "hid-multitouch" | "elan_i2c" | "hid-generic"
            )
            | ("001d", "rmi4_physical")
    ) {
        return None;
    }
    let name = read(dir.join("name"))?.to_ascii_lowercase();
    let props = u64::from_str_radix(&read(dir.join("properties"))?, 16).ok()?;
    // INPUT_PROP_POINTING_STICK, INPUT_PROP_POINTER and INPUT_PROP_DIRECT.
    let setting =
        if props & 0x20 != 0 && (name.contains("trackpoint") || name.contains("pointing stick")) {
            Setting::TrackPoint
        } else if props & 0x23 == 1
            && (name.contains("touchpad")
                || (driver == "rmi4_physical"
                    && name.starts_with("synaptics ")
                    && read(dir.join("capabilities/abs")).is_some_and(|bits| {
                        // ABS_MT_POSITION_X/Y must both be present on a physical RMI pad.
                        u64::from_str_radix(&bits.replace(' ', ""), 16)
                            .is_ok_and(|mask| (mask >> 53) & 3 == 3)
                    })))
        {
            Setting::Touchpad
        } else {
            return None;
        };
    Some((setting, driver))
}

impl Linux {
    pub fn is_thinkpad(&self) -> bool {
        let dmi = self.root.join("sys/class/dmi/id");
        read(dmi.join("sys_vendor"))
            .is_some_and(|v| v.eq_ignore_ascii_case("lenovo") || v.eq_ignore_ascii_case("ibm"))
            && ["product_name", "product_version", "product_family"]
                .iter()
                .any(|k| {
                    read(dmi.join(k))
                        .is_some_and(|v| v.to_ascii_lowercase().starts_with("thinkpad"))
                })
    }

    pub fn thinkpad_inputs(&self) -> Vec<Input> {
        let mut inputs = vec![];
        if !self.is_thinkpad() {
            return inputs;
        }
        for dir in files(&self.root.join("sys/class/input")) {
            if !basename(&dir)
                .and_then(|s| s.strip_prefix("input"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            {
                continue;
            }
            let Some((kind, driver)) = internal_pointer(&dir) else {
                continue;
            };
            inputs.extend(Input::detect(kind, &driver, dir.join("inhibited")));
            if kind == Setting::TrackPoint && driver == "psmouse" {
                for (setting, attribute) in [
                    (Setting::Sensitivity, "sensitivity"),
                    (Setting::Speed, "speed"),
                    (Setting::PressToSelect, "press_to_select"),
                ] {
                    inputs.extend(Input::detect(
                        setting,
                        &driver,
                        dir.join("device").join(attribute),
                    ));
                }
            }
        }
        let led = self.root.join("sys/class/leds/tpacpi::thinklight");
        if link(&led.join("device/driver")).as_deref() == Some("thinkpad_acpi")
            && read(led.join("max_brightness")).as_deref() == Some("1")
            && read(led.join("trigger")).is_none_or(|v| v.split_whitespace().any(|s| s == "[none]"))
        {
            // On models without a status method the LED driver always reports 0.
            let status = fs::read_to_string(self.root.join("proc/acpi/ibm/light"))
                .ok()
                .and_then(|v| {
                    v.lines()
                        .find_map(|line| match line.strip_prefix("status:")?.trim() {
                            "off" => Some(0),
                            "on" => Some(1),
                            _ => None,
                        })
                });
            inputs.extend(
                Input::detect(Setting::ThinkLight, "thinkpad_acpi", led.join("brightness"))
                    .filter(|i| Some(i.current) == status),
            );
        }
        inputs
    }
}
