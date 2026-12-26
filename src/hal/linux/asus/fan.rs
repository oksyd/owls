//! asus-wmi.c: fan_curve_enable_store(2) reapplies the current thermal
//! policy. throttle_thermal_policy_write disables ALL custom curves but
//! preserves the points. Mode 1 applies a complete buffered curve. Never
//! erase points, edit a live curve or write raw PWM values.
use super::super::{basename, files};
use super::{Interfaces, Linux, issue, number, read};
use rustix::fs::{Access, OFlags, access};
use std::{
    fs::OpenOptions,
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Curve {
    pub index: usize,
    pub enable: Option<u32>,
    pub points: Option<Vec<(u8, u8)>>,
    identity: Option<(u64, u64)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fans {
    pub curves: Vec<Curve>,
    pub verified: bool,
    pub permitted: bool,
    policy: Option<(PathBuf, u32)>,
    raw: Vec<(usize, u32)>,
    chip: PathBuf,
}

fn numbered(dir: &Path, prefix: &str) -> bool {
    basename(dir)
        .and_then(|s| s.strip_prefix(prefix))
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

fn local(path: &Path) -> bool {
    path.canonicalize().is_ok_and(|p| p == path)
}

// Do not infer the global policy from the existence of fan curve nodes.
// Without this feature the driver takes a different, model-specific branch.
fn thermal_policy(interfaces: &Interfaces<'_>) -> Option<(PathBuf, u32)> {
    let parent = interfaces.wmi.as_ref()?;
    let legacy = parent.join("throttle_thermal_policy");
    if legacy.try_exists().ok()? {
        let mode = number(&legacy)?;
        return (mode <= 2 && local(&legacy)).then_some((legacy, mode));
    }
    // CONFIG_ASUS_WMI_DEPRECATED_ATTRS can be off. Check the individual
    // asus-wmi profile device (not the aggregate ACPI profile).
    let dir = interfaces.kernel.root.join("sys/class/platform-profile");
    let mut devices = files(&dir).into_iter().filter(|d| {
        numbered(d, "platform-profile-") && read(d.join("name")).as_deref() == Some("asus-wmi")
    });
    let device = devices.next()?.canonicalize().ok()?;
    if devices.next().is_some() || !device.starts_with(parent) {
        return None;
    }
    let path = device.join("profile");
    let id = match read(&path)?.as_str() {
        "balanced" => 0,
        "performance" => 1,
        "quiet" => 2,
        _ => return None,
    };
    local(&path).then_some((path, id))
}

// Every advertised channel participates in the reset. Reject new layouts
// rather than silently skipping a partially exposed or fourth fan.
fn indices(chip: &Path) -> Option<Vec<usize>> {
    let mut found = [false; 3];
    for file in std::fs::read_dir(chip).ok()? {
        let file = file.ok()?;
        let name = file.file_name();
        let Some(channel) = name.to_str()?.strip_prefix("pwm") else {
            continue;
        };
        let index = channel.split('_').next()?.parse::<usize>().ok()?;
        *found.get_mut(index.checked_sub(1)?)? = true;
    }
    Some((1..=3).filter(|i| found[i - 1]).collect())
}

fn curve(chip: &Path, index: usize) -> Curve {
    let path = chip.join(format!("pwm{index}_enable"));
    let identity = path
        .symlink_metadata()
        .ok()
        .filter(|m| m.is_file())
        .map(|m| (m.dev(), m.ino()));
    let points = (1..=8)
        .map(|n| {
            let sample = |key| {
                let path = chip.join(format!("pwm{index}_auto_point{n}_{key}"));
                if !path.symlink_metadata().ok()?.is_file() {
                    return None;
                }
                u8::try_from(number(path)?).ok()
            };
            Some((sample("temp")?, sample("pwm")?))
        })
        .collect::<Option<Vec<_>>>();
    Curve {
        index,
        enable: identity
            .and_then(|_| number(path))
            .filter(|n| matches!(n, 1 | 2)),
        points,
        identity,
    }
}

fn raw_modes(dir: &Path) -> Option<Vec<(usize, u32)>> {
    // Keep independent manual/full-speed overrides intact. Raw PWM state
    // comes from a separate "asus" monitor and is never a write target.
    if !local(dir) {
        return None;
    }
    let mut modes = Vec::new();
    let channels = indices(dir)?;
    if !channels.contains(&1) {
        return None;
    }
    for index in channels {
        let path = dir.join(format!("pwm{index}_enable"));
        if !local(&path) {
            return None;
        }
        modes.push((index, number(path)?));
    }
    Some(modes)
}

impl Fans {
    pub fn probe(interfaces: &Interfaces<'_>) -> Option<Self> {
        let monitors = files(&interfaces.wmi.as_ref()?.join("hwmon"));
        let unique = |name: &str| {
            let mut chips = monitors.iter().filter(|dir| {
                numbered(dir, "hwmon") && read(dir.join("name")).as_deref() == Some(name)
            });
            let chip = chips.next()?;
            chips.next().is_none().then_some(chip)
        };
        let chip = unique("asus_custom_fan_curve")?.clone();
        if !local(&chip) {
            return None;
        }
        let curves = indices(&chip)?
            .into_iter()
            .map(|i| curve(&chip, i))
            .collect::<Vec<_>>();
        if curves.is_empty() {
            return None;
        }
        let raw = unique("asus")
            .and_then(|d| raw_modes(d))
            .unwrap_or_default();
        let policy = thermal_policy(interfaces);
        let verified = interfaces.stable()
            && policy.is_some()
            && !raw.is_empty()
            && raw.iter().all(|&(_, mode)| mode == 2)
            && curves
                .iter()
                .all(|c| c.enable.is_some() && c.points.is_some());
        let permitted = curves.iter().all(|c| {
            let path = chip.join(format!("pwm{}_enable", c.index));
            path.symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.mode() & 0o222 != 0)
                && access(&path, Access::WRITE_OK).is_ok()
        });
        Some(Self {
            curves,
            verified,
            permitted,
            policy,
            raw,
            chip,
        })
    }

    pub fn mode(&self) -> Option<&'static str> {
        if self.curves.iter().any(|c| c.enable.is_none()) {
            None
        } else if self.curves.iter().any(|c| c.enable == Some(1)) {
            Some("custom")
        } else {
            Some("auto")
        }
    }

    pub fn can_activate(&self) -> bool {
        self.verified
            && self.mode() == Some("auto")
            && self.curves.iter().all(|curve| {
                // Use only complete, rising curves with a nonzero cooling
                // floor and full duty at the hot end. Never invent points.
                curve.points.as_ref().is_some_and(|points| {
                    points.len() == 8
                        && points[0].1 >= 77
                        && points[7].0 <= 90
                        && points[7].1 == 255
                        && points
                            .windows(2)
                            .all(|w| w[0].0 < w[1].0 && w[0].1 <= w[1].1)
                })
            })
    }

    pub fn activate(&self, kernel: &Linux) -> io::Result<()> {
        if !self.can_activate() || !self.permitted {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let fresh = || Self::probe(&Interfaces::new(kernel));
        if fresh().as_ref() != Some(self) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let mut expected = self.clone();
        let deadline = Instant::now() + Duration::from_secs(1);
        for (i, curve) in self.curves.iter().enumerate() {
            let path = self.chip.join(format!("pwm{}_enable", curve.index));
            let identity = curve.identity.ok_or(io::ErrorKind::InvalidData)?;
            let result = issue(&path, identity, "1\n", Some(deadline));
            expected.curves[i].enable = Some(1);
            let Some(observed) = fresh() else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            if result.is_ok() && observed == expected {
                continue;
            }
            // The driver sets its enabled flag before calling the firmware.
            // A failed store may have partially activated the bank. Restore
            // auto only while the driver, profile and curve data still match.
            let mut binding = observed.clone();
            for c in &mut binding.curves {
                c.enable = Some(2);
            }
            if binding == *self {
                observed.restore(kernel)?;
            }
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    pub fn restore(&self, kernel: &Linux) -> io::Result<()> {
        if !self.verified || !self.permitted {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let fresh = || Self::probe(&Interfaces::new(kernel));
        if fresh().as_ref() != Some(self) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let Some(active) = self.curves.iter().find(|c| c.enable == Some(1)) else {
            return Ok(());
        };
        let mut file = OpenOptions::new()
            .write(true)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32)
            .open(self.chip.join(format!("pwm{}_enable", active.index)))?;
        let metadata = file.metadata()?;
        if active.identity != Some((metadata.dev(), metadata.ino())) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        // Even a store error can leave cached "enabled" flags changed.
        // Never retry or attempt to re-apply an arbitrary user curve.
        if !matches!(file.write(b"2\n"), Ok(2)) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut after = fresh().ok_or(io::ErrorKind::InvalidData)?;
        if after.mode() != Some("auto") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        for (channel, before) in after.curves.iter_mut().zip(&self.curves) {
            channel.enable = before.enable;
        }
        if after != *self {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
}
