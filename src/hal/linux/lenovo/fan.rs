//! Linux thinkpad_acpi: only relinquish manual PWM control. Level 7 and
//! disengaged can be emergency cooling, so never lower either of those.
use super::{Linux, files, link, node, permitted, read, send};
use std::{fs, io, path::PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Fan {
    pub mode: &'static str,
    pub pwm: Option<u8>,
    pub watchdog: Option<u8>,
    pub can_restore: bool,
    path: PathBuf,
    identity: (u64, u64),
}

impl Fan {
    pub fn detect(kernel: &Linux) -> Option<Self> {
        if !kernel.is_thinkpad() {
            return None;
        }
        let platform = kernel.root.join("sys/devices/platform/thinkpad_hwmon");
        if link(&platform.join("driver")).as_deref() != Some("thinkpad_hwmon") {
            return None;
        }
        let chips = files(&platform.join("hwmon"))
            .into_iter()
            .filter(|chip| read(chip.join("name")).as_deref() == Some("thinkpad"))
            .collect::<Vec<_>>();
        let [chip] = chips.as_slice() else {
            return None;
        };
        let path = chip.join("pwm1_enable");
        if path.canonicalize().ok()? != path {
            return None;
        }
        let identity = node(&path)?;
        let mode = match read(&path)?.as_str() {
            "0" => "full-speed",
            "1" => "manual",
            "2" => "auto",
            _ => return None,
        };
        let pwm = read(chip.join("pwm1")).and_then(|s| s.parse::<u8>().ok());
        let watchdog = read(
            kernel
                .root
                .join("sys/bus/platform/drivers/thinkpad_hwmon/fan_watchdog"),
        )
        .and_then(|s| s.parse::<u8>().ok())
        .filter(|v| *v <= 120);
        let active = read(
            kernel
                .root
                .join("sys/module/thinkpad_acpi/parameters/fan_control"),
        )
        .as_deref()
            == Some("Y");
        // Older SFAN hardware accepts levels only. The driver advertises
        // auto explicitly on the TPEC path. Require a matching manual level.
        let proc = fs::read_to_string(kernel.root.join("proc/acpi/ibm/fan")).unwrap_or_default();
        let auto = proc.lines().any(|s| {
            s.strip_prefix("commands:")
                .is_some_and(|s| s.trim().starts_with("level <level>") && s.contains(", auto,"))
        });
        let level = proc
            .lines()
            .find_map(|s| s.strip_prefix("level:")?.trim().parse::<u8>().ok());
        // pwm1_enable=2 transfers control directly to the EC. A disabled
        // watchdog offers no fallback for a stalled manual controller and
        // must not prevent this recovery. Never arm or disable it here.
        let can_restore = active
            && auto
            && mode == "manual"
            && level.is_some_and(|v| v < 7 && pwm == Some((u16::from(v) * 255 / 7) as u8))
            && permitted(&path);
        Some(Self {
            mode,
            pwm,
            watchdog,
            can_restore,
            path,
            identity,
        })
    }

    pub fn restore(&self, kernel: &Linux) -> io::Result<()> {
        if !self.can_restore {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if Self::detect(kernel).as_ref() != Some(self) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        // Do not touch pwm1, the watchdog or module parameters.
        send(&self.path, self.identity, "2\n", None)?;
        if !Self::detect(kernel).is_some_and(|v| {
            v.identity == self.identity && v.mode == "auto" && v.watchdog == self.watchdog
        }) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
}
