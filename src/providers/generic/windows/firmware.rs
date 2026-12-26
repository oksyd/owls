//! ThinkPad BIOS policies. They apply at boot and never impersonate live
//! pointer, keyboard, fan, or graphics controls.
use super::graphics;
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::win32::{self, lenovo},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Instant};

const CONTROLLER: &str = "Lenovo BIOS WMI";
const SOURCE: &str = "Lenovo_BiosSetting";
pub(super) const GPU: &str = "lenovo-wmi.gpu.mode";

pub(super) struct Control {
    machine: [String; 4],
    expected: BTreeMap<String, String>,
    caps: Vec<Capability>,
}

pub(super) fn thinkpad(state: &Snapshot) -> bool {
    state.device.kind == "laptop"
        && state.device.vendor.eq_ignore_ascii_case("LENOVO")
        && state
            .device
            .model
            .to_ascii_lowercase()
            .starts_with("thinkpad ")
        && state.motherboard.vendor.eq_ignore_ascii_case("LENOVO")
        && !state.motherboard.model.is_empty()
        && !state.motherboard.bios.is_empty()
}

fn mode(value: &str) -> Option<&'static str> {
    match value {
        "DiscreteGfx" => Some("discrete"),
        "SwitchableGfx" => Some("hybrid"),
        _ => None,
    }
}

fn error(error: lenovo::Error) -> Failure {
    use lenovo::Error::*;
    match error {
        Unsupported => graphics::unsupported(),
        Denied => Failure::new(
            4,
            "Lenovo BIOS authorization unavailable. Passwords are not accepted",
        ),
        Busy => Failure::new(6, "Lenovo BIOS is busy. Restart before another change"),
        Changed => Failure::new(
            6,
            "Lenovo BIOS state, AC power or selections changed. Probe again",
        ),
        Rejected => Failure::new(8, "Lenovo BIOS rejected this setting"),
        Unavailable => Failure::new(3, "Lenovo WMI is unavailable"),
        Uncertain => Failure::new(
            12,
            "Cannot verify BIOS commit. Check firmware after restarting before retrying",
        ),
    }
}

pub(super) fn publish(
    state: &mut Snapshot,
    bios: &Result<lenovo::Bios, lenovo::Error>,
    enabled: bool,
    console: bool,
    sampled_at: u64,
) -> Option<Control> {
    let template = Capability {
        id: "lenovo.bios".into(),
        device: "bios".into(),
        kind: "firmware".into(),
        controller: CONTROLLER.into(),
        source: SOURCE.into(),
        updated_at: sampled_at,
        ..Default::default()
    };
    let data = match bios {
        Ok(data) => data,
        Err(lenovo::Error::Unsupported) => return None,
        Err(reason) => {
            state.capabilities.push(Capability {
                status: if *reason == lenovo::Error::Denied {
                    Status::PermissionDenied
                } else {
                    Status::Unavailable
                },
                ..template
            });
            return None;
        }
    };
    let supported = thinkpad(state);
    let mut caps = Vec::new();
    for (key, value) in &data.current {
        let mut setting = Capability {
            id: format!("lenovo.bios.{key}"),
            device: key.clone(),
            current: json!(value),
            status: Status::ReadOnly,
            readable: true,
            verified: true,
            persistence: "firmware".into(),
            ..template.clone()
        };
        if matches!(key.as_str(), "TrackPoint" | "TouchPad") {
            state.capabilities.push(Capability {
                id: format!("lenovo.input.{key}"),
                kind: key.to_ascii_lowercase(),
                ..setting.clone()
            });
        }
        let options = data.choices.get(key);
        let gpu = key == "GraphicsDevice";
        if let Some(options) = options {
            setting.choices = options
                .iter()
                .filter(|v| *v == value || lenovo::safe_target(&data.current, key, v))
                .cloned()
                .collect();
        }
        if gpu
            && supported
            && setting.choices.len() == 2
            && let Some(current) = mode(value)
        {
            setting.id = GPU.into();
            setting.device = "system".into();
            setting.kind = "gpu_switch".into();
            setting.current = json!(current);
            setting.choices = vec!["hybrid".into(), "discrete".into()];
        }
        if supported && enabled {
            if !data.unlocked {
                setting.condition =
                    "BIOS authentication is configured or unknown. Owls does not accept passwords"
                        .into();
            } else if data.methods && setting.choices.len() >= 2 && (!gpu || setting.id == GPU) {
                setting.reboot = !gpu;
                if state.ac_connected != Some(true) {
                    setting.status = Status::Blocked;
                    setting.condition =
                        "Connect AC power before changing ThinkPad BIOS settings".into();
                } else if gpu && !console {
                    setting.status = Status::Blocked;
                    setting.condition =
                        "GPU switching requires the active local desktop session".into();
                } else {
                    setting.status = Status::Available;
                    setting.writable = true;
                    setting.condition =
                        "Close other BIOS tools. Save commits all staged changes. Restart required"
                            .into();
                }
            }
        }
        if setting.writable || setting.id == GPU {
            caps.push(setting.clone());
        }
        state.capabilities.push(setting);
    }
    (!caps.is_empty()).then(|| Control {
        machine: [
            state.device.vendor.clone(),
            state.device.model.clone(),
            state.motherboard.model.clone(),
            state.motherboard.bios.clone(),
        ],
        expected: data.current.clone(),
        caps,
    })
}

impl Control {
    fn validate(&self, cap: &Capability) -> Result<(), Failure> {
        if !self.caps.contains(cap) {
            return Err(graphics::unsupported());
        }
        let id = win32::identity();
        let machine = [id.vendor, id.model, id.board_model, id.bios].map(Option::unwrap_or_default);
        if machine != self.machine {
            return Err(error(lenovo::Error::Changed));
        }
        Ok(())
    }

    pub(super) fn route(&self, cap: &Capability) -> Result<(), Failure> {
        self.validate(cap)?;
        if cap.id != GPU {
            return Err(graphics::unsupported());
        }
        graphics::route(
            cap.current.as_str().ok_or_else(graphics::unsupported)?,
            false,
        )
    }

    pub(super) fn apply(
        &self,
        cap: &Capability,
        target: &Value,
        preview: bool,
    ) -> Result<(), Failure> {
        let started = Instant::now();
        self.validate(cap)?;
        if !cap.writable
            || cap.status != Status::Available
            || !cap.choices.iter().any(|v| target == v)
        {
            return Err(graphics::unsupported());
        }
        let (key, value) = if cap.id == GPU {
            let value = match (cap.current.as_str(), target.as_str()) {
                (Some("hybrid"), Some("discrete")) => "DiscreteGfx",
                (Some("discrete"), Some("hybrid")) => "SwitchableGfx",
                _ => return Err(graphics::unsupported()),
            };
            ("GraphicsDevice", value)
        } else {
            if cap.kind != "firmware" || cap.device == "GraphicsDevice" {
                return Err(graphics::unsupported());
            }
            (
                cap.device.as_str(),
                target.as_str().ok_or_else(graphics::unsupported)?,
            )
        };
        let mut route = Ok(());
        let result = lenovo::apply(&self.expected, key, value, preview, started, || {
            if cap.id == GPU {
                route = graphics::route(cap.current.as_str().unwrap_or_default(), true);
            }
            route.is_ok()
        });
        route?;
        result.map_err(error)?;
        if preview {
            Ok(())
        } else {
            Err(Failure::new(
                7,
                "Lenovo BIOS accepted the change. Restart to verify the setting",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn laptop() -> Snapshot {
        let mut state = Snapshot::default();
        state.device.vendor = "LENOVO".into();
        state.device.kind = "laptop".into();
        state.device.model = "ThinkPad T14 (21XX)".into();
        state.motherboard.vendor = "LENOVO".into();
        state.motherboard.model = "21XX".into();
        state.motherboard.bios = "1.0".into();
        state.ac_connected = Some(true);
        state
    }

    fn settings() -> lenovo::Bios {
        lenovo::Bios {
            current: [
                ("GraphicsDevice".into(), "SwitchableGfx".into()),
                ("BootDisplayDevice".into(), "LCD".into()),
                ("TrackPoint".into(), "Enable".into()),
                ("TouchPad".into(), "Disable".into()),
                ("FnKeyAsPrimary".into(), "Enable".into()),
                ("ePrivacyLock".into(), "Disable".into()),
            ]
            .into(),
            choices: [
                (
                    "GraphicsDevice".into(),
                    vec!["SwitchableGfx".into(), "DiscreteGfx".into()],
                ),
                ("TrackPoint".into(), vec!["Enable".into(), "Disable".into()]),
                ("TouchPad".into(), vec!["Disable".into(), "Enable".into()]),
                (
                    "FnKeyAsPrimary".into(),
                    vec!["Enable".into(), "Disable".into()],
                ),
            ]
            .into(),
            unlocked: true,
            methods: true,
        }
    }

    #[test]
    fn only_confirmed_firmware_controls_and_guarded_mux_are_exposed() {
        let mut state = laptop();
        assert!(publish(&mut state, &Ok(settings()), true, true, 1).is_some());
        let writable: Vec<_> = state.capabilities.iter().filter(|c| c.writable).collect();
        assert_eq!(writable.len(), 3);
        assert!(
            writable
                .iter()
                .any(|c| c.device == "TouchPad" && c.reboot && c.current == "Disable")
        );
        assert!(
            writable
                .iter()
                .any(|c| c.device == "FnKeyAsPrimary" && c.reboot)
        );
        let mux = writable.iter().find(|c| c.id == GPU).unwrap();
        assert_eq!(mux.current, "hybrid");
        assert_eq!(mux.choices, ["hybrid", "discrete"]);
        assert!(!mux.reboot);
        assert!(
            !state
                .capabilities
                .iter()
                .any(|c| c.kind == "firmware" && c.device == "GraphicsDevice")
        );
    }

    #[test]
    fn fail_closed_on_password_power_model_or_missing_commit_method() {
        for case in 0..5 {
            let mut bios = settings();
            let mut state = laptop();
            match case {
                0 => bios.unlocked = false,
                1 => state.ac_connected = None,
                2 => state.device.model = "IdeaPad".into(),
                3 => bios.methods = false,
                _ => (),
            }
            publish(&mut state, &Ok(bios), case != 4, true, 1);
            assert!(state.capabilities.iter().all(|c| !c.writable));
        }
    }

    #[test]
    fn no_direct_firmware_mux_or_switch_in_session_zero() {
        for (lcd, console) in [(false, true), (true, false)] {
            let mut bios = settings();
            if !lcd {
                bios.current
                    .insert("BootDisplayDevice".into(), "ExternalDisplay".into());
            }
            let mut state = laptop();
            publish(&mut state, &Ok(bios), true, console, 1);
            assert!(
                state.capabilities.iter().all(
                    |c| !c.writable || (c.kind != "gpu_switch" && c.device != "GraphicsDevice")
                )
            );
        }
    }
}
