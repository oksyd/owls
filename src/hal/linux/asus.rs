//! ASUS laptop kernel attributes. Names come from the driver's ABI, never from IPC.
//! See drivers/platform/x86/{asus-armoury.c,asus-armoury.h,asus-wmi.c}.
pub(crate) mod fan;
pub(crate) mod gpu;
pub(crate) mod rgb;

use super::{Linux, link, read};
use rustix::fs::{Access, OFlags, access};
use std::{
    cell::OnceCell,
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const ARMOURY: &str = "sys/class/firmware-attributes/asus-armoury";
const PLATFORM: &str = "sys/devices/platform/asus-nb-wmi";
const LIGHTBAR: &str = "sys/class/leds/asus::lightbar";
const KEYBOARD: &str = "sys/class/leds/asus::kbd_backlight";
const ATTRIBUTES: &[&str] = &[
    "panel_overdrive",
    "screen_auto_brightness",
    "mini_led_mode",
    "panel_hd_mode",
    "gpu_mux_mode",
    "dgpu_disable",
    "dgpu_power_state",
    "egpu_enable",
    "egpu_connected",
    "charge_mode",
    "ppt_pl1_spl",
    "ppt_pl2_sppt",
    "ppt_pl3_fppt",
    "ppt_apu_sppt",
    "ppt_platform_sppt",
    "nv_dynamic_boost",
    "nv_temp_target",
    "nv_tgp",
    "nv_base_tgp",
    "boot_sound",
    "mcu_powersave",
    "lid_resume",
    "fan_boost_mode",
    "lightbar",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Attribute {
    pub name: &'static str,
    pub source: &'static str,
    pub current: Option<u32>,
    pub choices: Vec<u32>,
    pub limits: Option<(u32, u32, u32)>,
    pub default: Option<u32>,
    pub denied: bool,
    pub permitted: bool,
    pub trusted: bool,
    pub unreliable_readback: bool,
    path: PathBuf,
    identity: (u64, u64),
    power: Option<bool>,
    nvidia: Option<String>,
}

impl Attribute {
    // The legacy WMI nodes do not advertise per-model, per-supply limits.
    // nv_base_tgp is telemetry and is never a target.
    pub fn tunable(&self) -> bool {
        self.source == "asus-armoury"
            && matches!(
                self.name,
                "ppt_pl1_spl"
                    | "ppt_pl2_sppt"
                    | "ppt_pl3_fppt"
                    | "ppt_apu_sppt"
                    | "ppt_platform_sppt"
                    | "nv_dynamic_boost"
                    | "nv_temp_target"
                    | "nv_tgp"
            )
    }

    pub fn accepts(&self, value: u32) -> bool {
        if !self.tunable() {
            return self.choices.contains(&value);
        }
        self.limits.is_some_and(|(min, max, step)| {
            // The driver's power_limits table uses u8 values. Reject missing
            // or fixed ranges and malformed thermal limits before any write.
            let valid = match self.name {
                "nv_temp_target" => min >= 50 && max <= 87,
                "nv_dynamic_boost" => max <= 25,
                "nv_tgp" => max <= u32::from(u8::MAX),
                _ => min > 0 && max <= u32::from(u8::MAX),
            };
            valid
                && min < max
                && step > 0
                && (max - min).is_multiple_of(step)
                && (min..=max).contains(&value)
                && (value - min).is_multiple_of(step)
        })
    }

    pub fn supports_write(&self) -> bool {
        self.tunable()
            || matches!(
                self.name,
                "panel_overdrive"
                    | "mini_led_mode"
                    | "screen_auto_brightness"
                    | "lightbar"
                    | "boot_sound"
                    | "mcu_powersave"
                    | "lid_resume"
            )
    }

    pub fn apply(&self, kernel: &Linux, target: u32) -> io::Result<()> {
        if !self.supports_write() || !self.trusted || !self.permitted || !self.accepts(target) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.send(kernel, target, None)?;
        // asus-wmi queues lightbar updates on a workqueue. Never repeat the write.
        let attempts = if self.name == "lightbar" { 5 } else { 1 };
        for attempt in 0..attempts {
            if attempt != 0 {
                std::thread::sleep(Duration::from_millis(20));
            }
            // Recheck the channel and the whole binding, including LED
            // triggers, after a firmware change or a driver rebind.
            let Some(mut updated) = self.resample(kernel) else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            if updated.current == Some(target) {
                updated.current = self.current;
                if updated != *self {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                return Ok(());
            }
        }
        Err(io::ErrorKind::InvalidData.into())
    }

    fn resample(&self, kernel: &Linux) -> Option<Self> {
        let interfaces = Interfaces::new(kernel);
        let gpu = self.nvidia.is_some() && self.nvidia == interfaces.active_nvidia();
        interfaces.attribute(self.name, gpu)
    }

    fn send(&self, kernel: &Linux, target: u32, deadline: Option<Instant>) -> io::Result<()> {
        let current = self.resample(kernel);
        if current.as_ref() != Some(self) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if self.tunable() && self.power != kernel.power().0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        issue(&self.path, self.identity, &format!("{target}\n"), deadline)
    }
}

fn issue(
    path: &Path,
    identity: (u64, u64),
    command: &str,
    deadline: Option<Instant>,
) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .custom_flags(OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    let stat = file.metadata()?;
    if (stat.dev(), stat.ino()) != identity {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    // A second write to sysfs would be a second command.
    if deadline.is_some_and(|limit| Instant::now() >= limit) {
        return Err(io::ErrorKind::TimedOut.into());
    }
    if file.write(command.as_bytes())? != command.len() {
        return Err(io::ErrorKind::WriteZero.into());
    }
    Ok(())
}

fn number(path: impl AsRef<Path>) -> Option<u32> {
    read(path)?.parse().ok()
}

fn choices(text: Option<String>, separator: char) -> Vec<u32> {
    text.and_then(|s| {
        s.split(separator)
            .map(|v| v.parse::<u32>().ok())
            .collect::<Option<_>>()
    })
    .unwrap_or_default()
}

fn wmi_driver(dir: &Path) -> bool {
    matches!(
        link(&dir.join("driver")).as_deref(),
        Some("asus-nb-wmi" | "asus-wmi")
    )
}

// Earlier asus-armoury decoded a literal zero on read, and on MODE2 sent
// the mode index rather than its firmware mapping. No sysfs flag exposes
// the fix (upstream d2d2e7c8fb37, backported in 7.0.11).
fn mini_led_readback_fixed(release: &str) -> bool {
    if release.contains("-rc") {
        return false;
    }
    let mut components = release
        .split(['-', '+'])
        .next()
        .unwrap_or_default()
        .split('.')
        .map(|value| value.parse::<u32>().ok());
    let (Some(Some(major)), Some(Some(minor)), Some(Some(patch))) =
        (components.next(), components.next(), components.next())
    else {
        return false;
    };
    (major, minor, patch) >= (7, 0, 11)
}

pub(crate) struct Interfaces<'a> {
    kernel: &'a Linux,
    armoury: Option<PathBuf>,
    wmi: Option<PathBuf>,
    power: OnceCell<Option<bool>>,
    nvidia: OnceCell<Option<String>>,
}

impl<'a> Interfaces<'a> {
    pub fn new(kernel: &'a Linux) -> Self {
        let class = kernel.root.join(ARMOURY);
        let platform = kernel.root.join(PLATFORM);
        // device_create(..., NULL, ...) makes a virtual class device without a
        // device/driver link. Validate that particular class instance instead.
        let expected = kernel
            .root
            .join("sys/devices/virtual/firmware-attributes/asus-armoury");
        let armoury = class
            .canonicalize()
            .ok()
            .filter(|path| *path == expected)
            .map(|path| path.join("attributes"));
        let wmi = wmi_driver(&platform).then_some(platform);
        Self {
            kernel,
            armoury,
            wmi,
            power: OnceCell::new(),
            nvidia: OnceCell::new(),
        }
    }

    fn active_nvidia(&self) -> Option<String> {
        self.nvidia
            .get_or_init(|| {
                // An attached XG Mobile or disabled dGPU makes the owner of
                // an NVIDIA firmware setting ambiguous. Do not switch either.
                for name in ["egpu_connected", "egpu_enable", "dgpu_disable"] {
                    if let Some((source, path)) = self.resolve(name) {
                        if source == "asus-nb-wmi" && !path.try_exists().ok()? && !path.is_symlink()
                        {
                            continue;
                        }
                        if path.canonicalize().ok()? != path || number(path)? != 0 {
                            return None;
                        }
                    }
                }
                let mut adapters = self
                    .kernel
                    .graphics()
                    .into_iter()
                    .filter(|gpu| gpu.vendor.as_deref() == Some("0x10de"));
                let gpu = adapters.next()?;
                if adapters.next().is_some()
                    || gpu.runtime.as_deref() != Some("active")
                    || gpu.driver.as_deref() != Some("nvidia")
                {
                    return None;
                }
                Some(format!("{}:{}", gpu.id, gpu.model?))
            })
            .clone()
    }

    pub fn attributes(&self, gpu_active: bool) -> impl Iterator<Item = Attribute> + '_ {
        ATTRIBUTES
            .iter()
            .filter_map(move |name| self.attribute(name, gpu_active))
    }

    pub fn pending_reboot(&self) -> Option<bool> {
        match number(self.armoury.as_ref()?.join("pending_reboot"))? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn resolve(&self, name: &str) -> Option<(&'static str, PathBuf)> {
        if name == "lightbar" {
            let led = self.kernel.root.join(LIGHTBAR);
            return wmi_driver(&led.join("device"))
                .then(|| ("asus::lightbar", led.join("brightness")));
        }
        if name != "lid_resume"
            && let Some(dir) = &self.armoury
        {
            let entry = dir.join(name);
            // Do not fall back to the legacy alias if a modern channel is
            // present but unreadable, malformed or temporarily unavailable.
            if !entry
                .symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                return Some(("asus-armoury", entry.join("current_value")));
            }
        }
        let legacy = match name {
            "panel_overdrive" => "panel_od",
            "ppt_pl3_fppt" => "ppt_fppt",
            "screen_auto_brightness" | "panel_hd_mode" | "dgpu_power_state" => {
                return None;
            }
            other => other,
        };
        Some(("asus-nb-wmi", self.wmi.as_ref()?.join(legacy)))
    }

    fn attribute(&self, name: &'static str, gpu_active: bool) -> Option<Attribute> {
        let (source, path) = self.resolve(name)?;
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() {
            return None;
        }
        let parent = path.parent()?;
        let sleeping = !gpu_active && name.starts_with("nv_");
        let sample = (!sleeping).then(|| fs::read_to_string(&path));
        let denied =
            matches!(&sample, Some(Err(err)) if err.kind() == io::ErrorKind::PermissionDenied);
        let current = sample
            .and_then(Result::ok)
            .and_then(|s| s.trim().parse().ok());
        let mut attr = Attribute {
            name,
            source,
            current,
            denied,
            choices: Vec::new(),
            limits: None,
            default: None,
            permitted: meta.mode() & 0o222 != 0 && access(&path, Access::WRITE_OK).is_ok(),
            trusted: false,
            unreliable_readback: source == "asus-armoury"
                && name == "mini_led_mode"
                && !read(self.kernel.root.join("proc/sys/kernel/osrelease"))
                    .is_some_and(|release| mini_led_readback_fixed(&release)),
            identity: (meta.dev(), meta.ino()),
            power: None,
            nvidia: None,
            path: path.clone(),
        };
        if sleeping {
            return Some(attr);
        }
        if source == "asus-armoury" {
            match read(parent.join("type")).as_deref() {
                Some("enumeration") => {
                    attr.choices = choices(read(parent.join("possible_values")), ';');
                }
                Some("integer") => {
                    attr.default = number(parent.join("default_value"));
                    if let (Some(lo), Some(hi), Some(step)) = (
                        number(parent.join("min_value")),
                        number(parent.join("max_value")),
                        number(parent.join("scalar_increment")),
                    ) && lo <= hi
                        && step > 0
                    {
                        attr.limits = Some((lo, hi, step));
                    }
                }
                _ => {}
            }
        } else {
            attr.choices = match name {
                // asus-wmi exposes fixed 0/1 attributes here. The
                // asus-armoury aliases above must supply an explicit enum.
                "panel_overdrive" | "boot_sound" | "mcu_powersave" | "lid_resume" => vec![0, 1],
                "mini_led_mode" => choices(read(parent.join("available_mini_led_mode")), ' '),
                "lightbar" if number(parent.join("max_brightness")) == Some(1) => vec![0, 1],
                _ => Vec::new(),
            };
        }
        if attr.tunable() {
            attr.power = *self.power.get_or_init(|| self.kernel.power().0);
            let nvidia = name.starts_with("nv_");
            if nvidia {
                attr.nvidia = self.active_nvidia();
            }
            attr.trusted = attr.power.is_some()
                && (!nvidia || attr.nvidia.is_some())
                && self.stable()
                && path.canonicalize().is_ok_and(|p| p == path)
                && [
                    "type",
                    "min_value",
                    "max_value",
                    "default_value",
                    "scalar_increment",
                ]
                .iter()
                .all(|key| {
                    parent
                        .join(key)
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_file())
                })
                && current.is_some_and(|v| attr.accepts(v))
                && attr.default.is_some_and(|v| attr.accepts(v));
        } else if attr.supports_write() {
            let known =
                attr.choices == [0, 1] || (name == "mini_led_mode" && attr.choices == [0, 1, 2]);
            let trigger = parent.join("trigger");
            let idle = name != "lightbar"
                || matches!(trigger.try_exists(), Ok(false))
                || read(trigger).is_some_and(|s| s.split_whitespace().any(|v| v == "[none]"));
            let stable = self.stable();
            let local = path.canonicalize().is_ok_and(|p| {
                p == path
                    || (name == "lightbar"
                        && p == self
                            .kernel
                            .root
                            .join(PLATFORM)
                            .join("leds/asus::lightbar/brightness"))
            });
            attr.trusted = known
                && !attr.unreliable_readback
                && idle
                && stable
                && local
                && current.is_some_and(|v| attr.choices.contains(&v));
        }
        Some(attr)
    }

    pub(super) fn stable(&self) -> bool {
        if self.armoury.is_some() {
            self.pending_reboot() == Some(false)
        } else {
            // A broken modern alias must not accidentally enable a
            // deprecated write endpoint.
            self.kernel
                .root
                .join(ARMOURY)
                .symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        }
    }

    pub fn keyboard_rgb(&self) -> bool {
        let dir = self.kernel.root.join(KEYBOARD);
        wmi_driver(&dir.join("device"))
            && (dir.join("kbd_rgb_mode").is_file() || dir.join("kbd_rgb_state").is_file())
    }

    pub fn wmi_present(&self) -> bool {
        self.wmi.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn unbound_foreign_or_redirected_wmi_nodes_cannot_be_written() {
        let root = tempfile::tempdir().unwrap();
        let linux = Linux::from_root(root.path());
        let base = root.path().join(PLATFORM);
        fs::create_dir_all(&base).unwrap();
        let panel = base.join("panel_od");
        let driver = base.join("driver");
        fs::write(&panel, "0").unwrap();
        let probe = || Interfaces::new(&linux).attribute("panel_overdrive", false);
        assert!(probe().is_none());
        symlink("foreign", &driver).unwrap();
        assert!(probe().is_none());
        fs::remove_file(&driver).unwrap();
        symlink("asus-nb-wmi", &driver).unwrap();
        let attr = probe().unwrap();
        let decoy = root.path().join("other");
        fs::rename(&panel, &decoy).unwrap();
        symlink(&decoy, &panel).unwrap();
        assert!(probe().is_none());
        assert_eq!(
            attr.apply(&linux, 1).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(fs::read_to_string(decoy).unwrap(), "0");
    }

    #[test]
    fn require_a_stable_kernel_with_the_armoury_mini_led_fix() {
        for old in ["", "7.0", "7.0.10", "7.0.1-vendor", "7.1.0-rc1", "7.x.11"] {
            assert!(!mini_led_readback_fixed(old));
        }
        for fixed in ["7.0.11", "7.1.0-arch1-1", "7.2.1+custom"] {
            assert!(mini_led_readback_fixed(fixed));
        }
    }
}
