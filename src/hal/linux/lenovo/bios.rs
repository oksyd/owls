//! Only the exact ThinkPad BIOS enumerations in Lenovo's BIOS Settings
//! Dictionary are writable. Never enumerate secrets or stage a bulk save.
use super::{Linux, basename, files, node, permitted, read, send};
use std::{fs, io, time::Instant};

const LMI: &str = "sys/class/firmware-attributes/thinklmi";
const VIRTUAL: &str = "sys/devices/virtual/firmware-attributes/thinklmi";
const KEYS: &[&str] = &[
    "KeyboardBeep",
    "StartupOptionKeys",
    "CPUPowerManagement",
    "FnCtrlKeySwap",
    "FnSticky",
    "FnKeyAsPrimary",
    "FnKeyLock",
    "FnLock",
    "HotKeyMode",
    "TrackPoint",
    "TouchPad",
    "TrackPad",
    "ThinkPadNumLock",
    "AlwaysOnUSB",
    "ChargeInBatteryMode",
    "WakeOnLAN",
    "WakeOnLANDock",
    "KeyboardIllumination",
    "GraphicsDevice",
    "BootDisplayDevice",
    "ePrivacyLock",
    "OnByAcAttach",
    "AdaptiveThermalManagementAC",
    "AdaptiveThermalManagementBattery",
    "CPUBoost",
    "IntelligentCooling",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BiosItem {
    pub key: String,
    pub value: String,
    pub choices: Vec<String>,
    pub(super) identity: (u64, u64),
    pub(super) verified: bool,
    pub(super) writable: bool,
}

fn valid(key: &str, values: &[String]) -> bool {
    let allowed: &[&str] = match key {
        "TrackPoint" | "TouchPad" if values.iter().any(|v| v == "Automatic") => {
            &["Disable", "Automatic"]
        }
        "CPUPowerManagement" => &["Disable", "Automatic"],
        "TrackPoint"
        | "TouchPad"
        | "KeyboardBeep"
        | "StartupOptionKeys"
        | "FnCtrlKeySwap"
        | "FnSticky"
        | "FnKeyAsPrimary"
        | "FnLock"
        | "FnKeyLock"
        | "AlwaysOnUSB"
        | "ChargeInBatteryMode"
        | "WakeOnLANDock"
        | "OnByAcAttach" => &["Disable", "Enable"],
        "AdaptiveThermalManagementAC" | "AdaptiveThermalManagementBattery" => {
            &["Balanced", "MaximizePerformance"]
        }
        "WakeOnLAN" => &["Disable", "ACOnly", "ACandBattery"],
        "GraphicsDevice" => &["SwitchableGfx", "DiscreteGfx"],
        "BootDisplayDevice" => &["LCD", "ExternalDisplay"],
        _ => return false,
    };
    values.len() == allowed.len()
        && allowed
            .iter()
            .all(|expected| values.iter().any(|v| v == expected))
}

impl BiosItem {
    pub fn verified(&self) -> bool {
        self.verified
    }

    pub fn configurable(&self) -> bool {
        self.writable && !matches!(self.key.as_str(), "GraphicsDevice" | "BootDisplayDevice")
    }

    // Firmware policy applies to the next boot. Runtime input state cannot
    // tell us whether another built-in pointer will be usable at that point.
    pub fn permits(&self, all: &[Self], value: &str) -> bool {
        let other = match (self.key.as_str(), value) {
            ("TrackPoint", "Disable") => "TouchPad",
            ("TouchPad", "Disable") => "TrackPoint",
            _ => return true,
        };
        all.iter().any(|item| {
            item.key == other
                && item.verified
                && matches!(item.value.as_str(), "Enable" | "Automatic")
        })
    }

    pub fn apply(&self, kernel: &Linux, value: &str) -> io::Result<()> {
        if !self.configurable() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let current = kernel.thinkpad_bios();
        if !current.contains(self) || !self.permits(&current, value) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.stage(kernel, value, None)
    }

    // GraphicsDevice is deliberately not accessible via apply(). Its caller
    // must have rechecked the internal display route and firmware policy.
    pub(super) fn stage(
        &self,
        kernel: &Linux,
        value: &str,
        deadline: Option<Instant>,
    ) -> io::Result<()> {
        if !self.writable
            || self.key == "BootDisplayDevice"
            || (self.key == "GraphicsDevice" && deadline.is_none())
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if !valid(&self.key, &self.choices) || !self.choices.iter().any(|c| c == value) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let path = kernel
            .root
            .join(LMI)
            .join("attributes")
            .join(&self.key)
            .join("current_value");
        let id = self.identity;
        if !kernel.thinkpad_single_save() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        send(&path, id, &format!("{value}\n"), deadline)
    }
}

impl Linux {
    pub fn thinkpad_pending(&self) -> Option<bool> {
        match read(self.root.join(LMI).join("attributes/pending_reboot"))?.as_str() {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        }
    }

    pub(crate) fn thinkpad_bios(&self) -> Vec<BiosItem> {
        self.thinkpad_bios_items(KEYS)
    }

    fn thinkpad_single_save(&self) -> bool {
        let lmi = self.root.join(LMI);
        // think-lmi includes certificate authentication in this flag.
        self.thinkpad_pending() == Some(false)
            && read(lmi.join("attributes/save_settings")).as_deref() == Some("single")
            && read(lmi.join("authentication/Admin/is_enabled")).as_deref() == Some("0")
    }

    pub(super) fn graphics_bios(&self) -> Vec<BiosItem> {
        self.thinkpad_bios_items(&["GraphicsDevice", "BootDisplayDevice"])
    }

    fn thinkpad_bios_items(&self, keys: &[&str]) -> Vec<BiosItem> {
        if !self.is_thinkpad() {
            return vec![];
        }
        let lmi = self.root.join(LMI);
        let dir = lmi.join("attributes");
        let real = self.root.join(VIRTUAL);
        let trusted = lmi.canonicalize().is_ok_and(|actual| actual == real)
            && fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir());
        let single = trusted && self.thinkpad_single_save();
        let mut result = files(&dir)
            .into_iter()
            .filter_map(|p| {
                let key = basename(&p)?;
                if !keys.iter().any(|k| k.eq_ignore_ascii_case(key))
                    || !fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir())
                {
                    return None;
                }
                let path = p.join("current_value");
                let identity = node(&path)?;
                let value = read(&path).filter(|v| v.len() <= 80)?;
                let choices = read(p.join("possible_values"))
                    .and_then(|line| {
                        let values = line.split(';').map(str::trim).collect::<Vec<_>>();
                        (values.len() <= 32
                            && values.iter().all(|s| !s.is_empty() && s.len() <= 80))
                        .then(|| values.into_iter().map(str::to_owned).collect::<Vec<_>>())
                    })
                    .unwrap_or_default();
                let verified = trusted
                    && valid(key, &choices)
                    && choices.contains(&value)
                    && read(p.join("type")).as_deref() == Some("enumeration")
                    && path.canonicalize().is_ok_and(|v| {
                        v == real.join("attributes").join(key).join("current_value")
                    });
                let writable = verified && single && permitted(&path);
                Some(BiosItem {
                    key: key.into(),
                    value,
                    choices,
                    verified,
                    writable,
                    identity,
                })
            })
            .collect::<Vec<_>>();
        let usb = result
            .iter()
            .any(|v| v.key == "AlwaysOnUSB" && v.verified && v.value == "Enable");
        for v in &mut result {
            // The firmware hides this dependent setting when USB charging is off.
            if v.key == "ChargeInBatteryMode" && !usb {
                v.writable = false;
            }
        }
        result
    }
}
