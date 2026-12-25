//! ThinkPad-specific capabilities. Firmware, cooling and display channels are independently verified.
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::linux::{
        Linux,
        lenovo::{BiosItem, Fan, Input, Privacy, Setting, gpu},
    },
};
use serde_json::{Value, json};
use std::io::ErrorKind;

pub(crate) struct Control {
    pub(crate) capability: Capability,
    channel: Channel,
}

enum Channel {
    PointerOrLight(Input),
    Firmware(BiosItem),
    Graphics(Box<gpu::Switch>),
    Fan(Fan),
    Privacy(Privacy),
}

impl Control {
    pub(crate) fn write(&self, kernel: &Linux, value: &Value) -> Result<(), Failure> {
        if !self.capability.writable || self.capability.status != Status::Available {
            return Err(Failure::new(3, "ThinkPad setting is read-only"));
        }
        let result = match &self.channel {
            Channel::Graphics(_) => return self.graphics(kernel, value, true),
            Channel::Fan(fan) if value == "auto" => fan.restore(kernel),
            Channel::Fan(_) => {
                return Err(Failure::new(2, "Only firmware fan control can be restored"));
            }
            Channel::Privacy(privacy) => privacy.apply(
                kernel,
                value
                    .as_bool()
                    .ok_or_else(|| Failure::new(2, "Expected a PrivacyGuard switch"))?,
            ),
            Channel::Firmware(item) => item.apply(
                kernel,
                value
                    .as_str()
                    .ok_or_else(|| Failure::new(2, "Expected a firmware choice"))?,
            ),
            Channel::PointerOrLight(input) => {
                let target = if input.setting.is_number() {
                    value.as_u64().and_then(|v| u8::try_from(v).ok())
                } else {
                    value.as_bool().map(u8::from)
                }
                .ok_or_else(|| Failure::new(2, "Invalid ThinkPad setting"))?;
                input.apply(kernel, target)
            }
        };
        result.map_err(|e| match e.kind() {
            ErrorKind::InvalidInput => Failure::new(2, "Invalid ThinkPad setting"),
            ErrorKind::InvalidData => Failure::new(12, "ThinkPad setting readback failed"),
            ErrorKind::WouldBlock => Failure::new(6, "ThinkPad setting or device changed"),
            ErrorKind::PermissionDenied => Failure::new(4, "Kernel denied ThinkPad setting"),
            _ => Failure::new(8, "ThinkPad setting failed"),
        })
    }
}

pub(crate) fn probe(kernel: &Linux, state: &mut Snapshot, enabled: bool) -> Vec<Control> {
    if !state.device.vendor.eq_ignore_ascii_case("lenovo")
        && !state.device.vendor.eq_ignore_ascii_case("ibm")
    {
        return vec![];
    }
    let mut controls = Vec::new();
    let inputs = kernel.thinkpad_inputs();
    let mut caps = Vec::new();
    for input in &inputs {
        let (kind, device) = match input.setting {
            Setting::TrackPoint => ("trackpoint", "trackpoint"),
            Setting::Touchpad => ("touchpad", "touchpad"),
            Setting::PressToSelect => ("trackpoint_press_to_select", "trackpoint"),
            Setting::Speed => ("trackpoint_speed", "trackpoint"),
            Setting::Sensitivity => ("trackpoint_sensitivity", "trackpoint"),
            Setting::ThinkLight => ("keyboard_thinklight", "thinklight"),
        };
        let numeric = input.setting.is_number();
        let can_disable = input.can_disable(&inputs);
        let duplicate = inputs.iter().filter(|i| i.setting == input.setting).count() > 1;
        let status = if duplicate {
            Status::Conflict
        } else if !enabled || (!can_disable && input.current != 0) {
            Status::ReadOnly
        } else if !input.permitted {
            Status::PermissionDenied
        } else {
            Status::Available
        };
        caps.push(Capability {
            id: format!("lenovo.{kind}.{}", input.inode),
            device: device.into(),
            kind: kind.into(),
            controller: input.driver.clone(),
            source: "sysfs".into(),
            status,
            readable: true,
            verified: !duplicate,
            writable: status == Status::Available,
            restorable: status == Status::Available && can_disable,
            min: numeric.then_some(0),
            max: numeric.then_some(255),
            step: numeric.then_some(1),
            current: if numeric {
                json!(input.current)
            } else {
                json!(input.current != 0)
            },
            condition: if !can_disable {
                "Keep one built-in pointer enabled".into()
            } else if input.setting == Setting::TrackPoint {
                "Configure button scrolling in the desktop's pointing stick settings.".into()
            } else if numeric || input.setting == Setting::PressToSelect {
                "Driver-cached value".into()
            } else {
                String::new()
            },
            persistence: "runtime".into(),
            updated_at: state.timestamp,
            ..Default::default()
        });
    }
    for (input, capability) in inputs.into_iter().zip(caps) {
        if !state.controllers.contains(&input.driver) {
            state.controllers.push(input.driver.clone());
        }
        state.capabilities.push(capability.clone());
        controls.push(Control {
            channel: Channel::PointerOrLight(input),
            capability,
        });
    }
    let attributes = kernel.thinkpad_bios();
    platform(kernel, state, enabled, &attributes, &mut controls);
    if !attributes.is_empty() {
        if !state
            .controllers
            .iter()
            .any(|controller| controller == "think-lmi")
        {
            state.controllers.push("think-lmi".into());
        }
        if let Some(pending) = kernel.thinkpad_pending() {
            state.capabilities.push(Capability {
                id: "think-lmi.pending_reboot".into(),
                device: "system".into(),
                kind: "firmware_pending_reboot".into(),
                source: "firmware-attributes".into(),
                controller: "think-lmi".into(),
                status: Status::ReadOnly,
                readable: true,
                verified: true,
                current: json!(pending),
                updated_at: state.timestamp,
                ..Default::default()
            });
        }
    }
    for item in &attributes {
        let choices: Vec<_> = item
            .choices
            .iter()
            .filter(|v| **v == item.value || item.permits(&attributes, v))
            .cloned()
            .collect();
        let writable = enabled && item.configurable() && choices.len() >= 2;
        let capability = Capability {
            id: format!("think-lmi.{}", item.key),
            device: item.key.clone(),
            kind: "firmware".into(),
            source: "firmware-attributes".into(),
            controller: "think-lmi".into(),
            status: if writable {
                Status::Available
            } else {
                Status::ReadOnly
            },
            writable,
            verified: item.verified(),
            reboot: true,
            readable: true,
            current: json!(item.value),
            condition: if item.configurable() && choices.len() < 2 {
                "Keep another built-in pointer enabled at startup".into()
            } else {
                String::new()
            },
            choices,
            persistence: "firmware".into(),
            updated_at: state.timestamp,
            ..Default::default()
        };
        state.capabilities.push(capability.clone());
        if writable {
            controls.push(Control {
                channel: Channel::Firmware(item.clone()),
                capability,
            });
        }
    }
    controls
}

impl Control {
    pub(crate) fn verify_gpu_route(&self, kernel: &Linux) -> Result<(), Failure> {
        if let Channel::Graphics(switch) = &self.channel
            && self.capability.verified
            && switch.verified_route(kernel)
        {
            Ok(())
        } else {
            Err(Failure::new(
                12,
                "Could not verify the ThinkPad internal display route",
            ))
        }
    }
    pub(crate) fn check_gpu(&self, kernel: &Linux, value: &Value) -> Result<(), Failure> {
        self.graphics(kernel, value, false)
    }
    fn graphics(&self, kernel: &Linux, value: &Value, write: bool) -> Result<(), Failure> {
        let Channel::Graphics(switch) = &self.channel else {
            return Err(Failure::new(3, "Not a ThinkPad graphics controller"));
        };
        if !self.capability.writable {
            return Err(Failure::new(4, "ThinkPad graphics control is read-only"));
        }
        let Some(mode @ ("hybrid" | "discrete")) = value.as_str() else {
            return Err(Failure::new(2, "Invalid ThinkPad graphics mode"));
        };
        switch
            .request(kernel, mode, write)
            .map_err(|err| match err {
                gpu::Error::Conflict(reason) => Failure::new(6, reason),
                gpu::Error::Denied => Failure::new(4, "ThinkPad firmware control is unavailable"),
                gpu::Error::Write => Failure::new(8, "Graphics setting failed"),
                gpu::Error::Pending => Failure::new(
                    7,
                    "ThinkPad graphics change accepted. Restart to activate it",
                ),
                gpu::Error::Unverified => {
                    Failure::new(12, "Could not verify the staged ThinkPad graphics change")
                }
            })
    }
}

fn platform(
    kernel: &Linux,
    state: &mut Snapshot,
    enabled: bool,
    bios: &[BiosItem],
    controls: &mut Vec<Control>,
) {
    let timestamp = state.timestamp;
    let status = |write| {
        if write {
            Status::Available
        } else {
            Status::ReadOnly
        }
    };
    let mut register = |cap: Capability, channel: Option<Channel>| {
        if let Some(channel) = channel
            && cap.verified
        {
            controls.push(Control {
                channel,
                capability: cap.clone(),
            });
        }
        if !state.controllers.contains(&cap.controller) {
            state.controllers.push(cap.controller.clone());
        }
        state.capabilities.push(cap);
    };
    if let Some(switch) = gpu::Switch::probe(kernel, bios, state.ac_connected) {
        let verified = switch.verified();
        let writable = enabled && switch.writable();
        let condition = "Connect AC power, disconnect external displays and select ThinkPad LCD as the boot display. Restart to apply the firmware setting.";
        register(
            Capability {
                id: "think-lmi.gpu.mode".into(),
                kind: "gpu_switch".into(),
                device: "system".into(),
                source: "firmware-attributes".into(),
                controller: "think-lmi".into(),
                current: json!(switch.mode()),
                choices: vec!["hybrid".into(), "discrete".into()],
                status: if verified {
                    status(writable)
                } else {
                    Status::Unverified
                },
                verified,
                writable,
                readable: switch.mode().is_some(),
                condition: condition.into(),
                persistence: "firmware".into(),
                updated_at: timestamp,
                ..Default::default()
            },
            Some(Channel::Graphics(Box::new(switch))),
        );
    }
    if let Some(privacy) = Privacy::detect(kernel) {
        let writable = enabled && privacy.writable;
        register(
            Capability {
                id: "thinkpad_acpi.display_privacy_guard".into(),
                kind: "display_privacy_guard".into(),
                device: "internal".into(),
                controller: "thinkpad_acpi".into(),
                source: "drm".into(),
                current: json!(privacy.active),
                verified: true,
                readable: true,
                writable,
                restorable: writable,
                status: status(writable),
                condition: if privacy.locked {
                    "Firmware has locked PrivacyGuard."
                } else {
                    "Requires matching DRM and ThinkPad LCD shadow states."
                }
                .into(),
                persistence: "runtime".into(),
                updated_at: timestamp,
                ..Default::default()
            },
            Some(Channel::Privacy(privacy)),
        );
    }
    if let Some(fan) = Fan::detect(kernel) {
        let base = |kind: &str, current: Value| Capability {
            id: format!("thinkpad_acpi.{kind}"),
            kind: kind.into(),
            device: "system".into(),
            source: "hwmon".into(),
            controller: "thinkpad_acpi".into(),
            verified: true,
            readable: true,
            status: Status::ReadOnly,
            current,
            updated_at: timestamp,
            ..Default::default()
        };
        if let Some(watchdog) = fan.watchdog {
            register(
                Capability {
                    unit: "s".into(),
                    condition: "Configured timeout. Zero disables the watchdog.".into(),
                    ..base("fan_watchdog", json!(watchdog))
                },
                None,
            );
        }
        if let Some(pwm) = fan.pwm {
            register(
                Capability {
                    min: Some(0),
                    max: Some(255),
                    condition: "Driver setting. Cached while firmware manages the fan.".into(),
                    ..base("fan_pwm", json!(pwm))
                },
                None,
            );
        }
        let writable = enabled && fan.can_restore;
        let condition = "Restoring automatic cooling requires manual mode, an active watchdog and a non-emergency level.";
        register(
            Capability {
                status: status(writable),
                writable,
                choices: if fan.can_restore {
                    vec!["auto".into()]
                } else {
                    vec![]
                },
                condition: condition.into(),
                ..base("fan_mode", json!(fan.mode))
            },
            Some(Channel::Fan(fan)),
        );
    }
}

#[cfg(test)]
mod tests;
