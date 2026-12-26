use crate::core::{
    Change, Failure, Snapshot,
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

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub version: u32,
    pub name: String,
    pub performance: Option<Mode>,
    pub graphics: Option<Mode>,
    pub cooling: Option<Mode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fans: Vec<Fan>,
    pub battery: Option<Limit>,
    pub lighting: Option<Lighting>,
    pub display: Option<Display>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mode {
    pub mode: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fan {
    pub device: String,
    pub mode: String,
    pub curve: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limit {
    pub device: Option<String>,
    pub charge_limit: u8,
    pub start: Option<u8>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lighting {
    pub device: Option<String>,
    pub brightness: Option<u8>,
    pub effect: Option<String>,
    pub color: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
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
        if self.version != 1
            || self.name.is_empty()
            || self.name.len() > 64
            || !self
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(invalid("Unsupported version or invalid profile name"));
        }
        if self.fans.len() > 32 || (self.cooling.is_some() && !self.fans.is_empty()) {
            return Err(invalid(
                "Use either cooling.mode or individual fans (up to 32)",
            ));
        }
        if self.changes()?.is_empty() {
            return Err(invalid("Empty profile"));
        }
        Ok(())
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
        if name == "battery-saver" {
            if state.batteries.is_empty() {
                return None;
            }
            if state.batteries.len() == 1
                && state
                    .capabilities
                    .iter()
                    .any(|c| c.kind == "battery_charge_limit" && c.writable)
            {
                p.battery = Some(Limit {
                    device: Some(state.batteries[0].id.clone()),
                    charge_limit: 80,
                    start: None,
                });
            }
        }
        p.plan(state).ok()?;
        Some(p)
    }

    fn changes(&self) -> Result<Vec<Change>, Failure> {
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
        if let Some(p) = &self.battery {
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

    pub fn plan(&self, state: &Snapshot) -> Result<Vec<Operation>, Failure> {
        self.validate()?;
        let mut channels = HashSet::new();
        self.changes()?
            .iter()
            .map(|change| {
                let op = prepare(state, change)?;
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
                Ok(op)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
