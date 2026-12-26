use crate::core::{
    Change, Failure, Snapshot,
    control::Control,
    safety::{Operation, prepare},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashSet;

pub const BUILTINS: [&str; 7] = [
    "silent",
    "balanced",
    "performance",
    "gaming",
    "battery-saver",
    "cooling",
    "custom",
];

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub version: u32,
    pub name: String,
    pub performance: Option<Mode>,
    pub graphics: Option<Mode>,
    pub cooling: Option<Mode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fans: Vec<Fan>,
    // Existing single-pack profiles keep their original [battery] section.
    pub battery: Option<Limit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batteries: Vec<Limit>,
    pub lighting: Option<Lighting>,
    pub display: Option<Display>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Mode {
    pub mode: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Fan {
    pub device: String,
    pub mode: String,
    pub curve: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Limit {
    pub device: Option<String>,
    pub charge_limit: u8,
    pub start: Option<u8>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Lighting {
    pub device: Option<String>,
    pub brightness: Option<u8>,
    pub effect: Option<String>,
    pub color: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Display {
    pub refresh_rate: u16,
}

pub fn invalid(reason: &str) -> Failure {
    Failure::new(2, reason)
}

impl Profile {
    pub fn parse(text: &str) -> Result<Self, Failure> {
        if text.len() > 65536 {
            return Err(invalid("Profile exceeds 64 KiB"));
        }
        let mut profile: Self =
            toml::from_str(text).map_err(|_| invalid("Invalid profile TOML or unknown fields"))?;
        if profile.version == 0 {
            profile.version = 1;
        }
        profile.validate()?;
        Ok(profile)
    }
    pub fn validate(&self) -> Result<(), Failure> {
        self.validated_changes().map(|_| ())
    }

    pub(crate) fn valid_name(name: &str) -> bool {
        !name.is_empty()
            && name.len() <= 128
            && name.chars().count() <= 64
            && name.trim() == name
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
    }

    fn validated_changes(&self) -> Result<Vec<Change>, Failure> {
        if self.version != 1 || !Self::valid_name(&self.name) {
            return Err(invalid("Unsupported version or invalid profile name"));
        }
        if self.fans.len() > 32 || (self.cooling.is_some() && !self.fans.is_empty()) {
            return Err(invalid(
                "Use either cooling.mode or individual fans (up to 32)",
            ));
        }
        let changes = self.changes()?;
        if changes.is_empty() {
            return Err(invalid("Empty profile"));
        }
        Ok(changes)
    }

    pub fn builtin(state: &Snapshot, name: &str) -> Option<Self> {
        let modes: &[&str] = match name {
            "silent" | "battery-saver" => &["quiet", "low-power", "cool"],
            "balanced" => &["balanced"],
            "performance" | "gaming" => &["performance", "balanced-performance"],
            "cooling" => &["cool", "balanced"],
            "custom" => &["custom"],
            _ => return None,
        };
        let supported = |kind: &str, value: &str| {
            state
                .capabilities
                .iter()
                .any(|c| c.kind == kind && c.choices.iter().any(|s| s == value))
        };
        let mut p = Self {
            version: 1,
            name: name.to_owned(),
            ..Default::default()
        };
        if let Some(mode) = modes.iter().find(|m| supported("performance_profile", m)) {
            p.performance = Some(Mode {
                mode: (*mode).into(),
            });
        }
        let curve = match name {
            "gaming" | "cooling" => "airflow",
            "silent" => "silent",
            _ => "auto",
        };
        for c in &state.capabilities {
            if c.kind == "fan_curve"
                && !crate::core::safety::strix_header(c)
                && c.writable
                && c.choices.iter().any(|item| item == curve)
            {
                p.fans.push(Fan {
                    device: c.device.clone(),
                    mode: if curve == "auto" { "auto" } else { "curve" }.into(),
                    curve: (curve != "auto").then(|| curve.into()),
                });
            }
        }
        // Saving energy while unplugged is independent of charging policy.
        // Only explicit charge settings may change the user's thresholds.
        if name == "battery-saver" && state.batteries.is_empty() {
            return None;
        }
        p.plan(state).ok()?;
        Some(p)
    }

    pub(crate) fn changes(&self) -> Result<Vec<Change>, Failure> {
        let mut changes = Vec::new();
        let mut push = |kind: &str, device: Option<String>, value| {
            changes.push(Change {
                kind: kind.into(),
                device,
                value,
            })
        };
        if let Some(p) = &self.performance {
            push("performance_profile", None, json!(p.mode));
        }
        if let Some(p) = &self.graphics {
            push("gpu_switch", None, json!(p.mode));
        }
        if let Some(p) = &self.cooling {
            if p.mode != "auto" {
                return Err(invalid("Use per-fan curves"));
            }
            push("fan_curve", None, json!(p.mode));
        }
        for fan in &self.fans {
            let curve = match (fan.mode.as_str(), fan.curve.as_ref()) {
                ("auto", None) => "auto",
                ("curve", Some(name)) if name != "auto" => name,
                _ => return Err(invalid("Invalid fan configuration")),
            };
            push("fan_curve", Some(fan.device.clone()), json!(curve));
        }
        if self.battery.is_some() && !self.batteries.is_empty() {
            return Err(invalid("Use either battery or batteries in a profile"));
        }
        let mut slots = HashSet::new();
        for p in self.battery.iter().chain(&self.batteries) {
            match p.device.as_deref() {
                None if self.battery.is_some() => (),
                None => return Err(invalid("Specify a device for each battery in the profile")),
                Some(slot) if slot.is_empty() || slot.trim() != slot => {
                    return Err(invalid("Unknown device identifier"));
                }
                Some(slot) if !slots.insert(slot) => {
                    return Err(invalid("Overlapping charge settings for one battery"));
                }
                Some(_) => (),
            }
            if let Some(start) = p.start {
                push(
                    "battery_charge_threshold",
                    p.device.clone(),
                    json!([start, p.charge_limit]),
                );
            } else {
                push(
                    "battery_charge_limit",
                    p.device.clone(),
                    json!(p.charge_limit),
                );
            }
        }
        if let Some(p) = &self.lighting {
            if let Some(v) = p.brightness {
                push("keyboard_backlight", p.device.clone(), json!(v));
            }
            if let Some(v) = &p.effect {
                push("rgb_effect", p.device.clone(), json!(v));
            }
            if let Some(v) = &p.color {
                push("rgb_color", p.device.clone(), json!(v));
            }
        }
        if let Some(p) = &self.display {
            push("display_refresh_rate", None, json!(p.refresh_rate));
        }
        Ok(changes)
    }

    /// Reassemble only the rows explicitly selected in the tray. The command
    /// decoder keeps the editor and wire representation on the same types.
    #[cfg(any(feature = "desktop", feature = "snapshot", test))]
    pub(crate) fn compose(
        name: String,
        selected: impl IntoIterator<Item = Change>,
    ) -> Result<Self, Failure> {
        let mut profile = Self {
            version: 1,
            name,
            ..Self::default()
        };
        let mut count = 0;
        let mut batteries = Vec::new();
        for Change {
            kind,
            device,
            value,
        } in selected
        {
            count += 1;
            match Control::decode(&kind, value)? {
                Control::Performance(mode) => profile.performance = Some(Mode { mode }),
                Control::Graphics(mode) => {
                    profile.graphics = Some(Mode {
                        mode: mode.as_str().into(),
                    })
                }
                Control::FanCurve(curve) => {
                    if let Some(device) = device {
                        let auto = curve == "auto";
                        profile.fans.push(Fan {
                            device,
                            mode: if auto { "auto" } else { "curve" }.into(),
                            curve: (!auto).then_some(curve),
                        });
                    } else {
                        profile.cooling = Some(Mode { mode: curve });
                    }
                }
                Control::ChargeThresholds([start, charge_limit]) => {
                    batteries.push(Limit {
                        device,
                        charge_limit,
                        start: Some(start),
                    });
                }
                Control::ChargeLimit(charge_limit) => {
                    batteries.push(Limit {
                        device,
                        charge_limit,
                        start: None,
                    });
                }
                Control::RefreshRate(hz) => {
                    profile.display = Some(Display {
                        refresh_rate: hz.try_into().map_err(|_| invalid("Invalid refresh rate"))?,
                    });
                }
                control @ (Control::Backlight(_) | Control::Effect(_) | Control::Color(_)) => {
                    let light = profile.lighting.get_or_insert_with(|| Lighting {
                        device: device.clone(),
                        brightness: None,
                        color: None,
                        effect: None,
                    });
                    if light.device != device {
                        return Err(invalid("Ambiguous target. Specify --device"));
                    }
                    match control {
                        Control::Backlight(level) => {
                            light.brightness = Some(
                                level
                                    .try_into()
                                    .map_err(|_| invalid("Invalid brightness"))?,
                            )
                        }
                        Control::Effect(effect) => light.effect = Some(effect),
                        Control::Color(color) => light.color = Some(color),
                        _ => unreachable!(),
                    }
                }
                _ => return Err(invalid("Review this hardware control individually")),
            }
        }
        if batteries.len() == 1 {
            profile.battery = batteries.pop();
        } else {
            profile.batteries = batteries;
        }
        if profile.validated_changes()?.len() != count {
            return Err(invalid("Duplicate control channel"));
        }
        Ok(profile)
    }

    pub fn plan(&self, state: &Snapshot) -> Result<Vec<Operation>, Failure> {
        let changes = self.validated_changes()?;
        // A legacy implicit slot must never follow whichever of two packs
        // happens to expose a writable threshold today.
        if state.batteries.len() > 1 && self.battery.as_ref().is_some_and(|p| p.device.is_none()) {
            return Err(invalid("Specify a device for each battery in the profile"));
        }
        let mut channels = HashSet::new();
        let mut limits = HashSet::new();
        changes
            .iter()
            .map(|change| {
                let op = prepare(state, change)?;
                if changes.len() > 1 && matches!(op.control, Control::Graphics(_)) {
                    return Err(separate_graphics());
                }
                if crate::core::safety::thinkpad_graphics(&op.capability) {
                    return Err(Failure::new(
                        3,
                        "ThinkPad BIOS changes cannot be applied through a profile",
                    ));
                }
                if crate::core::safety::manual_only(&op) {
                    return Err(invalid("Review this hardware control individually"));
                }
                if crate::core::safety::strix_header(&op.capability)
                    || crate::core::safety::aura(&op.capability)
                {
                    return Err(invalid(
                        "Apply STRIX headers and desktop lighting separately from profiles",
                    ));
                }
                if !channels.insert(op.capability.id.clone()) {
                    return Err(invalid("Duplicate control channel"));
                }
                // Individual checks compare each requested limit against the
                // current peer. Also reject two converging targets before
                // either write can make the packs indistinguishable.
                if !state.simulated && op.capability.controller == "thinkpad_acpi" {
                    let target = match op.control {
                        Control::ChargeThresholds([start, end]) => Some((Some(start), end)),
                        Control::ChargeLimit(end) => state.batteries.iter()
                            .find(|battery| battery.id == op.capability.device)
                            .map(|battery| (battery.start, end)),
                        _ => None,
                    };
                    if target.is_some_and(|pair| !limits.insert(pair)) {
                        return Err(Failure::new(
                            6,
                            "Cannot verify independent battery addressing with identical thresholds",
                        ));
                    }
                }
                Ok(op)
            })
            .collect()
    }

    /// A profile can be valid for interactive use but require consent that
    /// a background rule cannot provide. Never silently drop a requested step.
    pub fn automatic_plan(&self, state: &Snapshot) -> Result<Vec<Operation>, Failure> {
        let ops = self.plan(state)?;
        check_batch(&ops, state.simulated, true)?;
        Ok(ops)
    }
}

fn separate_graphics() -> Failure {
    Failure::new(
        6,
        "Confirm a graphics mode separately from profiles and rules",
    )
}

/// Both the rule compiler and the final write path enforce the same constraints.
/// Graphics has its own approval path. A saved battery slot can outlive its pack.
pub(crate) fn check_batch(
    ops: &[Operation],
    simulated: bool,
    automatic: bool,
) -> Result<(), Failure> {
    let mut packs = HashSet::new();
    for op in ops {
        match op.control {
            Control::Graphics(_) => return Err(separate_graphics()),
            Control::ChargeLimit(_)
            | Control::ChargeThresholds(_)
            | Control::FullCharge(_)
            | Control::PauseCharge(_) => {
                if automatic && !simulated {
                    return Err(Failure::new(
                        6,
                        "Check battery identity and apply charge settings manually",
                    ));
                }
                if !packs.insert(&op.capability.device) {
                    return Err(invalid("Overlapping charge settings for one battery"));
                }
            }
            _ => (),
        }
        if automatic && (op.capability.reboot || matches!(op.control, Control::Firmware(_))) {
            return Err(Failure::new(
                11,
                "Explicit confirmation required for graphics or firmware changes",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editing_a_profile_preserves_explicit_channels_and_omissions() {
        for source in [
            "[performance]\nmode='quiet'\n[[fans]]\ndevice='fan0'\nmode='auto'\n[[fans]]\ndevice='fan1'\nmode='curve'\ncurve='quiet'\n[lighting]\ndevice='keyboard'\nbrightness=2\ncolor='#FFFFFF'\neffect='static'",
            "[battery]\ndevice='BAT0'\nstart=45\ncharge_limit=80",
            "[[batteries]]\ndevice='BAT1'\nstart=42\ncharge_limit=84\n[[batteries]]\ndevice='BAT0'\ncharge_limit=70",
            "[display]\nrefresh_rate=120\n[cooling]\nmode='auto'",
            "[graphics]\nmode='hybrid'",
        ] {
            let profile = Profile::parse(&format!("version=1\nname='Work 2'\n{source}")).unwrap();
            let edited =
                Profile::compose(profile.name.clone(), profile.changes().unwrap()).unwrap();
            assert_eq!(profile, edited);
        }
        assert!(Profile::compose(String::from("empty"), []).is_err());
        let mode = Change {
            kind: "performance_profile".into(),
            device: None,
            value: json!("quiet"),
        };
        assert!(Profile::compose(String::from("multiple"), [mode.clone(), mode]).is_err());
    }

    #[test]
    fn multi_pack_sections_require_one_explicit_target_per_slot() {
        let parse = |body: &str| Profile::parse(&format!("version=1\nname='Office'\n{body}"));
        let first = "[[batteries]]\ndevice='BAT0'\ncharge_limit=80";
        for other in [
            "[[batteries]]\ncharge_limit=60",
            "[[batteries]]\ndevice=''\ncharge_limit=60",
            "[[batteries]]\ndevice='BAT0'\nstart=40\ncharge_limit=60",
            "[battery]\ndevice='BAT1'\ncharge_limit=60",
        ] {
            assert!(parse(&format!("{first}\n{other}")).is_err());
        }
        let legacy = parse("[battery]\ncharge_limit=80").unwrap();
        let one = Profile::compose(legacy.name.clone(), legacy.changes().unwrap()).unwrap();
        assert_eq!(one, legacy);
        assert!(!toml::to_string(&one).unwrap().contains("batteries"));
    }

    #[test]
    fn parse_and_migrate() {
        let text = "version=0\nname='office'\n[battery]\ncharge_limit=80\n";
        let p = Profile::parse(text).unwrap();
        assert_eq!(p.version, 1);
        assert!(Profile::parse(&toml::to_string(&p).unwrap()).is_ok());
        for bad in ["[firmware]\nvalue=1", "script='shell'"] {
            assert!(Profile::parse(&format!("{text}{bad}")).is_err());
        }
        assert!(Profile::parse(&text.replace("version=0", "version=2")).is_err());
    }
}
