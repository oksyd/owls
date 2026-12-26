//! Standard Linux kernel interfaces. Reads tolerate absent or unplugged
//! devices. Only explicitly supported settings have a write operation.
pub mod asus;
pub mod battery;
pub mod brightness;
mod database;
mod distribution;
mod dmi;
pub(crate) mod graphics;
pub mod lenovo;
mod spd;
mod storage;
pub(crate) mod strix;
pub(crate) mod strix_cooling;
use crate::hal::{CpuTime, Identity, Memory};
pub use database::{Device, Input};
use rustix::fs::{Access, access};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::OnceLock,
};

#[derive(Debug)]
pub struct Linux {
    root: PathBuf,
    modules: OnceLock<Vec<crate::core::MemoryModule>>,
}

impl Default for Linux {
    fn default() -> Self {
        Self::from_root(Path::new("/"))
    }
}

fn read(path: impl AsRef<Path>) -> Option<String> {
    let value = fs::read_to_string(path).ok()?;
    let value = value.trim();
    (!value.is_empty() && !value.contains(char::is_control)).then(|| value.to_owned())
}

fn files(path: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(path)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .collect();
    files.sort();
    files
}

fn basename(path: &Path) -> Option<&str> {
    path.file_name()?.to_str()
}

fn link(path: &Path) -> Option<String> {
    basename(&fs::read_link(path).ok()?).map(str::to_owned)
}

fn fields(line: &str) -> Option<(&str, &str)> {
    line.split_once(':').map(|(k, v)| (k.trim(), v.trim()))
}

impl Linux {
    /// Used by fixtures and mounted Linux trees. Never set from IPC input.
    pub fn from_root(root: &Path) -> Self {
        Self {
            root: root.into(),
            modules: OnceLock::new(),
        }
    }

    pub fn identity(&self) -> Identity {
        let dmi = self.root.join("sys/class/dmi/id");
        let cpuinfo = fs::read_to_string(self.root.join("proc/cpuinfo")).unwrap_or_default();
        let mut identity = Identity {
            vendor: read(dmi.join("sys_vendor")),
            model: read(dmi.join("product_name")),
            chassis: read(dmi.join("chassis_type")).and_then(|id| id.parse().ok()),
            board_vendor: read(dmi.join("board_vendor")),
            board_model: read(dmi.join("board_name")),
            board_revision: read(dmi.join("board_version")),
            bios: read(dmi.join("bios_version")),
            modules: self
                .modules
                .get_or_init(|| {
                    let mut modules = dmi::modules(&self.root);
                    spd::enrich(&self.root, &mut modules);
                    modules
                })
                .clone(),
            kernel: read(self.root.join("proc/sys/kernel/osrelease")),
            ..Default::default()
        };
        identity.thinkpad_version(read(dmi.join("product_version")));
        let mut cores = BTreeSet::new();
        let mut threads = 0;
        for section in cpuinfo.split("\n\n") {
            let spec: BTreeMap<_, _> = section.lines().filter_map(fields).collect();
            if spec.contains_key("processor") {
                threads += 1;
            }
            if let (Some(socket), Some(core)) = (spec.get("physical id"), spec.get("core id")) {
                cores.insert((*socket, *core));
            }
            if identity.cpu.is_none() {
                identity.cpu = spec.get("model name").map(|v| v.to_string());
            }
        }
        identity.threads = (threads > 0).then_some(threads);
        identity.cores = (!cores.is_empty()).then_some(cores.len());
        identity
    }

    pub fn frequency_mhz(&self) -> Option<f64> {
        // scaling_cur_freq normally reports the last P-state requested by
        // the kernel, not a direct read of a hardware counter.
        let khz: u64 = read(
            self.root
                .join("sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq"),
        )?
        .parse()
        .ok()?;
        Some(khz as f64 / 1000.0)
    }

    pub fn cpu_times(&self) -> BTreeMap<String, CpuTime> {
        fs::read_to_string(self.root.join("proc/stat"))
            .unwrap_or_default()
            .lines()
            .take_while(|line| line.starts_with("cpu"))
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let name = fields.next()?;
                // guest and guest_nice are already included in user and nice.
                let times = fields
                    .take(8)
                    .map(str::parse::<u64>)
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?;
                Some((
                    name.to_owned(),
                    CpuTime {
                        total: times.iter().try_fold(0u64, |acc, t| acc.checked_add(*t))?,
                        idle: times
                            .get(3)?
                            .checked_add(times.get(4).copied().unwrap_or(0))?,
                    },
                ))
            })
            .collect()
    }

    pub fn memory(&self) -> Option<Memory> {
        let meminfo = fs::read_to_string(self.root.join("proc/meminfo")).ok()?;
        let items: BTreeMap<_, _> = meminfo.lines().filter_map(fields).collect();
        let bytes = |key| {
            items
                .get(key)?
                .strip_suffix(" kB")?
                .trim()
                .parse::<u64>()
                .ok()?
                .checked_mul(1024)
        };
        Some(Memory {
            total_bytes: bytes("MemTotal")?,
            available_bytes: bytes("MemAvailable")?,
        })
    }

    /// Only cached PCI/VRAM attributes, driver links and PM accounting
    /// are queried. Do not read DRM connector status, power, or GPU hwmon.
    pub fn graphics(&self) -> Vec<Graphics> {
        let mut cards = BTreeMap::new();
        for dir in files(&self.root.join("sys/class/drm")) {
            if !basename(&dir)
                .and_then(|v| v.strip_prefix("card"))
                .is_some_and(|n| n.parse::<u32>().is_ok())
            {
                continue;
            }
            let device = dir.join("device");
            let Ok(location) = device.canonicalize() else {
                continue;
            };
            let Some(id) = basename(&location) else {
                continue;
            };
            cards.entry(id.to_owned()).or_insert_with(|| {
                let driver = link(&device.join("driver"));
                let runtime = read(device.join("power/runtime_status"));
                let vram_bytes = match (driver.as_deref(), runtime.as_deref()) {
                    (Some("amdgpu"), Some("active")) => graphics::amdgpu_vram(&location),
                    _ => None,
                };
                Graphics {
                    id: id.to_owned(),
                    driver,
                    vendor: read(device.join("vendor")),
                    model: read(device.join("device")),
                    runtime,
                    vram_bytes,
                }
            });
        }
        cards.into_values().collect()
    }
}

pub struct Graphics {
    pub id: String,
    pub driver: Option<String>,
    pub vendor: Option<String>,
    pub model: Option<String>,
    pub runtime: Option<String>,
    pub vram_bytes: Option<u64>,
}

/// Standard power_supply class. A UPS or a peripheral battery should never
/// become a target for the computer's battery management policy.
#[derive(Debug)]
pub struct Supply {
    pub slot: String,
    pub model: Option<String>,
    pub status: Option<String>,
    pub percent: Option<u8>,
    pub power_uw: Option<u64>,
    pub voltage_uv: Option<u64>,
    pub temp_decic: Option<i64>,
    pub cycles: Option<u32>,
    pub energy_uwh: Option<u64>,
    pub energy_full_uwh: Option<u64>,
    pub energy_design_uwh: Option<u64>,
    pub charge_full_uah: Option<u64>,
    pub charge_design_uah: Option<u64>,
    pub start: Option<u8>,
    pub end: Option<u8>,
}

impl Linux {
    pub fn power(&self) -> (Option<bool>, Vec<Supply>) {
        let mut ac = None;
        let mut packs = Vec::new();
        for dir in files(&self.root.join("sys/class/power_supply")) {
            let get = |file: &str| read(dir.join(file));
            if get("scope").as_deref() == Some("Device") {
                continue;
            }
            match get("type").as_deref() {
                Some("Mains" | "USB" | "USB_C" | "USB_PD") => {
                    if let Some(online @ ("0" | "1")) = get("online").as_deref() {
                        ac = Some(ac.unwrap_or(false) || online == "1");
                    }
                }
                Some("Battery") if get("present").as_deref() != Some("0") => {
                    let Some(slot) = basename(&dir) else { continue };
                    let count = |key| get(key)?.parse::<u64>().ok();
                    let percent = |key| get(key)?.parse::<u8>().ok().filter(|&n| n <= 100);
                    packs.push(Supply {
                        slot: slot.to_owned(),
                        model: get("model_name"),
                        status: get("status"),
                        percent: percent("capacity"),
                        power_uw: count("power_now"),
                        voltage_uv: count("voltage_now"),
                        temp_decic: get("temp").and_then(|v| v.parse().ok()),
                        cycles: get("cycle_count").and_then(|v| v.parse().ok()),
                        energy_uwh: count("energy_now"),
                        energy_full_uwh: count("energy_full"),
                        energy_design_uwh: count("energy_full_design"),
                        charge_full_uah: count("charge_full"),
                        charge_design_uah: count("charge_full_design"),
                        start: percent("charge_control_start_threshold"),
                        end: percent("charge_control_end_threshold"),
                    });
                }
                _ => {}
            }
        }
        (ac, packs)
    }
}

#[derive(Clone)]
pub struct Monitor {
    pub id: String,
    pub device: Device,
    pub readings: Vec<Reading>,
    pub timestamp: u64,
    pub legacy_wmi: bool,
}

#[derive(Clone)]
pub struct Reading {
    pub channel: String,
    pub kind: Input,
    pub label: Option<String>,
    pub value: Option<i64>,
    pub denied: bool,
}

fn read_monitor(
    dir: &Path,
    id: &str,
    controller: &database::Controller,
    is_strix: bool,
    numeric: bool,
) -> Monitor {
    let family = controller.strix.filter(|_| is_strix);
    let mut readings = Vec::new();
    for file in files(dir) {
        let Some((channel, kind)) = basename(&file).and_then(|f| controller.input(f, is_strix))
        else {
            continue;
        };
        let label = if family.is_some() {
            strix::label(dir, channel)
        } else {
            read(dir.join(format!("{channel}_label")))
        };
        let result = if !numeric {
            Ok(None)
        } else if let Some(family) = family {
            strix::value(dir, channel, kind, family, label.as_deref())
        } else {
            fs::read_to_string(file.as_path()).map(|raw| {
                let fault = read(dir.join(format!("{channel}_fault")));
                raw.trim()
                    .parse()
                    .ok()
                    .filter(|_| fault.as_deref().is_none_or(|f| f == "0"))
            })
        };
        let denied = result
            .as_ref()
            .is_err_and(|err| err.kind() == io::ErrorKind::PermissionDenied);
        readings.push(Reading {
            channel: channel.to_owned(),
            kind,
            label,
            value: result.ok().flatten(),
            denied,
        });
    }
    Monitor {
        id: id.to_owned(),
        device: controller.device,
        readings,
        timestamp: 0,
        legacy_wmi: family == Some(database::Family::Wmi),
    }
}

impl Linux {
    pub(crate) fn monitors(
        &self,
        is_strix: bool,
        legacy: &strix::Legacy,
        timestamp: u64,
    ) -> Vec<Monitor> {
        let mut monitors = BTreeMap::new();
        for dir in files(&self.root.join("sys/class/hwmon")) {
            let Some(driver) = read(dir.join("name")) else {
                continue;
            };
            // Check the exact driver before enumerating any sensor values.
            let Some(controller) = database::lookup(&driver) else {
                continue;
            };
            // Never fall back to polling legacy ASUS WMI through the
            // generic reader if DMI is missing or describes another board.
            if !is_strix && controller.strix == Some(database::Family::Wmi) {
                continue;
            }
            let dir = match controller.strix.filter(|_| is_strix) {
                Some(family) => {
                    let Some(bound) = strix::verified(&self.root, &dir, &driver, family) else {
                        continue;
                    };
                    bound
                }
                None if is_strix && matches!(driver.as_str(), "asus" | "asus_ec_sensors") => {
                    continue;
                }
                None => dir,
            };
            if matches!(
                read(dir.join("device/power/runtime_status")).as_deref(),
                Some("suspended" | "suspending" | "resuming" | "error")
            ) {
                continue;
            }
            let parent = dir.join("device").canonicalize().ok();
            let id = match parent.as_deref().and_then(basename) {
                Some(location) => format!("{driver}@{location}"),
                None => driver.clone(),
            };
            // Skip aliases before opening any input, including WMI.
            if monitors.contains_key(&id) {
                continue;
            }
            let sample = |numeric| read_monitor(&dir, &id, controller, is_strix, numeric);
            let chip = if is_strix && controller.strix == Some(database::Family::Wmi) {
                legacy.capture(&dir, &id, timestamp, sample)
            } else {
                Some(sample(true))
            };
            if let Some(chip) = chip {
                monitors.insert(id, chip);
            }
        }
        monitors.into_values().collect()
    }
}

/// Fixed channels. Even a malformed IPC request cannot supply a file path
/// or address another LED, a PWM interface or a firmware attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Profile,
    Boost,
    IntelNoTurbo,
    AsusKeyboard,
    ThinkPadKeyboard,
}

impl Channel {
    fn path(self) -> &'static str {
        match self {
            Self::Profile => "sys/firmware/acpi/platform_profile",
            Self::Boost => "sys/devices/system/cpu/cpufreq/boost",
            Self::IntelNoTurbo => "sys/devices/system/cpu/intel_pstate/no_turbo",
            Self::AsusKeyboard => "sys/class/leds/asus::kbd_backlight/brightness",
            Self::ThinkPadKeyboard => "sys/class/leds/tpacpi::kbd_backlight/brightness",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Control {
    pub channel: Channel,
    pub current: Option<String>,
    pub choices: Vec<String>,
    pub maximum: Option<u32>,
    pub permitted: bool,
    pub verified: bool,
    pub boost_conflict: bool,
    boost: Option<BoostState>,
    inode: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BoostState {
    device: u64,
    intel_mode: Option<String>,
    nodes: BTreeMap<PathBuf, (u64, u64)>,
}

impl BoostState {
    // cpufreq_boost_trigger_state updates each active policy even when the
    // global value is unchanged. Preserve local overrides and never repair
    // them by issuing a second global command.
    fn policies(&mut self, dir: &Path, global: &str) -> io::Result<bool> {
        let mut local = None;
        let mut conflict = false;
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if !basename(&path)
                .and_then(|name| name.strip_prefix("policy"))
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            {
                continue;
            }
            let meta = path.symlink_metadata()?;
            if !meta.is_dir() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let attr = path.join("boost");
            self.nodes.insert(path, (meta.dev(), meta.ino()));
            let present = match attr.symlink_metadata() {
                Ok(meta) if meta.is_file() => {
                    let raw = fs::read_to_string(&attr)?;
                    let value = raw.trim();
                    if !matches!(value, "0" | "1") {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    conflict |= value != global;
                    self.nodes.insert(attr, (meta.dev(), meta.ino()));
                    true
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => return Err(e),
                _ => return Err(io::ErrorKind::InvalidData.into()),
            };
            // Older kernels only have the global switch. A mixture of
            // present and missing local switches is an incomplete snapshot.
            if *local.get_or_insert(present) != present {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Ok(conflict)
    }
}

impl Control {
    fn accepts(&self, value: &str) -> bool {
        match self.channel {
            Channel::Profile => self.choices.iter().any(|choice| choice == value),
            _ => self.maximum.is_some_and(|maximum| {
                value
                    .parse::<u32>()
                    .is_ok_and(|n| n <= maximum && n.to_string() == value)
            }),
        }
    }
}

impl Linux {
    fn control(&self, channel: Channel) -> Option<Control> {
        let path = self.root.join(channel.path());
        let metadata = fs::symlink_metadata(&path).ok().filter(|m| m.is_file())?;
        let mut control = Control {
            channel,
            current: read(&path),
            choices: vec![],
            maximum: None,
            permitted: access(&path, Access::WRITE_OK).is_ok(),
            verified: false,
            boost_conflict: false,
            boost: None,
            inode: metadata.ino(),
        };
        let dir = path.parent()?;
        let known = match channel {
            Channel::Boost | Channel::IntelNoTurbo => {
                control.maximum = Some(1);
                control.permitted &= !metadata.permissions().readonly();
                let mut boost = BoostState {
                    device: metadata.dev(),
                    intel_mode: None,
                    nodes: BTreeMap::new(),
                };
                if channel == Channel::IntelNoTurbo {
                    boost.intel_mode = read(dir.join("status"));
                    if !matches!(boost.intel_mode.as_deref(), Some("active" | "passive")) {
                        return Some(control);
                    }
                } else if let Some(global @ ("0" | "1")) = control.current.as_deref() {
                    match boost.policies(dir, global) {
                        Ok(conflict) => control.boost_conflict = conflict,
                        Err(e) => {
                            if e.kind() == io::ErrorKind::PermissionDenied {
                                control.current = None;
                                control.permitted = false;
                            }
                            return Some(control);
                        }
                    }
                }
                control.boost = Some(boost);
                !control.boost_conflict
            }
            Channel::Profile => {
                control.choices = read(dir.join("platform_profile_choices"))
                    .unwrap_or_default()
                    .split_whitespace()
                    .filter(|value| {
                        matches!(
                            *value,
                            "low-power"
                                | "cool"
                                | "quiet"
                                | "balanced"
                                | "balanced-performance"
                                | "performance"
                        )
                    })
                    .map(str::to_owned)
                    .collect();
                true
            }
            Channel::AsusKeyboard | Channel::ThinkPadKeyboard => {
                control.maximum = read(dir.join("max_brightness"))
                    .and_then(|n| n.parse().ok())
                    .filter(|&n| n > 0);
                match (channel, link(&dir.join("device/driver")).as_deref()) {
                    (Channel::AsusKeyboard, Some("asus")) => asus::rgb::hid_keyboard(dir),
                    (Channel::AsusKeyboard, Some("asus-nb-wmi" | "asus-wmi"))
                    | (Channel::ThinkPadKeyboard, Some("thinkpad_acpi")) => true,
                    _ => false,
                }
            }
        };
        control.verified = known && control.current.as_ref().is_some_and(|v| control.accepts(v));
        Some(control)
    }

    fn boost(&self) -> Option<Control> {
        match self.root.join(Channel::Boost.path()).symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => self.control(Channel::IntelNoTurbo),
            _ => self.control(Channel::Boost),
        }
    }

    pub fn controls(&self) -> Vec<Control> {
        [
            Channel::Profile,
            Channel::AsusKeyboard,
            Channel::ThinkPadKeyboard,
        ]
        .into_iter()
        .filter_map(|ch| self.control(ch))
        .chain(self.boost())
        .collect()
    }

    fn boost_readback(
        &self,
        before: &Control,
        target: &str,
        result: io::Result<()>,
    ) -> io::Result<()> {
        let Some(after) = self.boost() else {
            return Err(io::ErrorKind::UnexpectedEof.into());
        };
        if after.channel != before.channel
            || after.inode != before.inode
            || after.boost != before.boost
            || after.current.is_none()
        {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if after.boost_conflict {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if let Err(error) = result {
            return if after.current == before.current {
                Err(error)
            } else {
                Err(io::ErrorKind::InvalidData.into())
            };
        }
        if !after.verified || after.current.as_deref() != Some(target) {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }

    pub fn apply(&self, expected: &Control, target: &str) -> io::Result<()> {
        let current = self.control(expected.channel);
        if current.as_ref() != Some(expected) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if !expected.verified || !expected.permitted || !expected.accepts(target) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let path = self.root.join(expected.channel.path());
        use std::os::unix::fs::OpenOptionsExt;
        let mut handle = OpenOptions::new()
            .write(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(path)?;
        if handle.metadata()?.ino() != expected.inode {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        // sysfs consumes one complete write per operation. Retrying a
        // partial write as a second command could have different semantics.
        let command = format!("{target}\n");
        if let Some(boost) = &expected.boost {
            if handle.metadata()?.dev() != boost.device || self.boost().as_ref() != Some(expected) {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            if expected.current.as_deref() == Some(target) {
                return Ok(());
            }
            let result = handle.write(command.as_bytes()).and_then(|n| {
                if n == command.len() {
                    Ok(())
                } else {
                    Err(io::ErrorKind::WriteZero.into())
                }
            });
            return self.boost_readback(expected, target, result);
        }
        if handle.write(command.as_bytes())? != command.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boost_fixture() -> (tempfile::TempDir, Linux, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let kernel = Linux::from_root(temp.path());
        let dir = temp.path().join("sys/devices/system/cpu/cpufreq");
        for name in ["policy0", "policy4"] {
            fs::create_dir_all(dir.join(name)).unwrap();
        }
        fs::write(dir.join("boost"), "1\n").unwrap();
        (temp, kernel, dir)
    }

    #[test]
    fn boost_rejects_local_overrides_incomplete_reads_and_replaced_policies() {
        let (_temp, kernel, dir) = boost_fixture();
        fs::write(dir.join("policy0/boost"), "1\n").unwrap();
        assert!(!kernel.boost().unwrap().verified);
        let local = dir.join("policy4/boost");
        fs::write(&local, "unknown").unwrap();
        assert!(!kernel.boost().unwrap().verified);
        fs::write(&local, "0\n").unwrap();
        let conflict = kernel.boost().unwrap();
        assert!(conflict.boost_conflict && !conflict.verified);
        assert!(kernel.apply(&conflict, "0").is_err());
        fs::write(&local, "1\n").unwrap();
        let before = kernel.boost().unwrap();
        assert!(before.verified && !before.boost_conflict);
        fs::rename(&local, dir.join("old")).unwrap();
        fs::write(&local, "1\n").unwrap();
        assert_eq!(
            kernel.apply(&before, "0").unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(read(dir.join("boost")).unwrap(), "1");
    }

    #[test]
    fn boost_distinguishes_permission_errors_partial_updates_and_lost_readback() {
        use std::io::ErrorKind::{InvalidData, PermissionDenied, UnexpectedEof};
        let (_temp, kernel, dir) = boost_fixture();
        for name in ["policy0", "policy4"] {
            fs::write(dir.join(name).join("boost"), "1\n").unwrap();
        }
        let before = kernel.boost().unwrap();
        let failed = || {
            kernel
                .boost_readback(&before, "0", Err(PermissionDenied.into()))
                .unwrap_err()
                .kind()
        };
        assert_eq!(failed(), PermissionDenied);
        fs::write(dir.join("policy0/boost"), "0\n").unwrap();
        assert_eq!(failed(), InvalidData);
        fs::write(dir.join("policy0/boost"), "1\n").unwrap();
        // This fixture updates only the global file. A complete write must
        // still report the unchanged local switches and never retry.
        assert_eq!(kernel.apply(&before, "0").unwrap_err().kind(), InvalidData);
        assert_eq!(read(dir.join("boost")).unwrap(), "0");
        assert_eq!(read(dir.join("policy4/boost")).unwrap(), "1");
        for name in ["policy0", "policy4"] {
            fs::write(dir.join(name).join("boost"), "0\n").unwrap();
        }
        kernel.boost_readback(&before, "0", Ok(())).unwrap();
        fs::remove_file(dir.join("policy4/boost")).unwrap();
        assert_eq!(failed(), UnexpectedEof);
    }

    #[test]
    fn boost_supports_legacy_global_only_and_checks_intel_driver_mode() {
        use std::os::unix::fs::PermissionsExt;
        let (temp, kernel, dir) = boost_fixture();
        let intel = temp.path().join("sys/devices/system/cpu/intel_pstate");
        fs::create_dir_all(&intel).unwrap();
        fs::write(intel.join("status"), "active").unwrap();
        fs::write(intel.join("no_turbo"), "0\n").unwrap();
        let global = dir.join("boost");
        let before = kernel.boost().unwrap();
        assert_eq!(before.channel, Channel::Boost);
        kernel.apply(&before, "0").unwrap();
        assert_eq!(read(&global).unwrap(), "0");
        fs::set_permissions(&global, fs::Permissions::from_mode(0o444)).unwrap();
        assert!(!kernel.boost().unwrap().permitted);
        fs::remove_file(&global).unwrap();
        let active = kernel.boost().unwrap();
        assert_eq!(active.channel, Channel::IntelNoTurbo);
        fs::write(intel.join("status"), "passive").unwrap();
        assert!(kernel.apply(&active, "1").is_err());
        kernel.apply(&kernel.boost().unwrap(), "1").unwrap();
        fs::write(intel.join("status"), "off").unwrap();
        assert!(!kernel.boost().unwrap().verified);
    }

    #[test]
    fn unavailable_monitor_and_faulty_inputs_do_not_report_values() {
        let temp = tempfile::tempdir().unwrap();
        let kernel = Linux::from_root(temp.path());
        let dir = temp.path().join("sys/class/hwmon/hwmon3");
        fs::create_dir_all(dir.join("device/power")).unwrap();
        fs::write(dir.join("name"), "it8689").unwrap();
        fs::write(dir.join("temp1_input"), "42000").unwrap();
        fs::write(dir.join("temp1_fault"), "1").unwrap();
        assert_eq!(
            kernel.monitors(false, &strix::Legacy::default(), 0)[0].readings[0].value,
            None
        );
        fs::write(dir.join("device/power/runtime_status"), "suspended").unwrap();
        assert!(
            kernel
                .monitors(false, &strix::Legacy::default(), 0)
                .is_empty()
        );
    }

    #[test]
    fn refuses_a_replaced_interface_even_if_contents_match() {
        let temp = tempfile::tempdir().unwrap();
        let kernel = Linux::from_root(temp.path());
        let dir = temp.path().join("sys/firmware/acpi");
        fs::create_dir_all(&dir).unwrap();
        let profile = dir.join("platform_profile");
        fs::write(&profile, "quiet").unwrap();
        fs::write(dir.join("platform_profile_choices"), "quiet balanced").unwrap();
        let before = kernel.control(Channel::Profile).unwrap();
        fs::rename(&profile, dir.join("old")).unwrap();
        fs::write(&profile, "quiet").unwrap();
        assert_eq!(
            kernel.apply(&before, "balanced").unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(fs::read_to_string(profile).unwrap(), "quiet");
    }
}
