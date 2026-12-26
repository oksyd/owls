//! Keep settings with readback separate from one-shot firmware commands.
mod commands;
use super::{
    graphics::{Hardware, Sci, unsupported},
    reading,
};
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::win32::{
        asus::{Error, Feature, Setting},
        display, graphics,
    },
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub(super) struct Control {
    hardware: Hardware,
    entries: Vec<(Capability, Setting)>,
    commands: commands::Commands,
}

// Some ROG machines report a WMI backlight even though the keyboard is
// controlled by a separate HID endpoint. Exclude those families and boards.
// https://github.com/torvalds/linux/blob/v6.16/include/linux/platform_data/x86/asus-wmi.h
fn keyboard(model: &str, board: &str) -> bool {
    let model = model.to_ascii_lowercase();
    let board = board.to_ascii_uppercase();
    !["zephyrus", "flow", "strix", "scar", "ally", "proart"]
        .iter()
        .any(|s| model.contains(s))
        && ![
            "GA40", "GA50", "GA60", "GU60", "GV30", "GV60", "GZ30", "GX65", "RC71L", "G513",
            "G614", "G615", "G634", "G635", "G713", "G733", "G814", "G815", "G834", "G835",
        ]
        .iter()
        .any(|s| board.contains(s))
}

fn panel(feature: Feature) -> bool {
    matches!(feature, Feature::Overdrive | Feature::AutomaticBrightness) || mini(feature)
}

fn mini(feature: Feature) -> bool {
    matches!(feature, Feature::MiniLed | Feature::MiniLed2024)
}

fn capability(setting: Setting, status: Status, timestamp: u64) -> Capability {
    let feature = setting.feature;
    let (name, device, kind) = match feature {
        Feature::Keyboard => ("keyboard_backlight", "keyboard", "keyboard_backlight"),
        Feature::Lightbar => ("lightbar", "lightbar", "rgb_lightbar"),
        Feature::BootSound => ("boot_sound", "system", "boot_sound"),
        Feature::McuPowersave => ("mcu_powersave", "system", "mcu_powersave"),
        Feature::LidResume => ("lid_resume", "system", "lid_resume"),
        Feature::Overdrive => ("panel_overdrive", "internal", "display_panel_overdrive"),
        Feature::AutomaticBrightness => (
            "screen_auto_brightness",
            "internal",
            "display_auto_brightness",
        ),
        Feature::MiniLed | Feature::MiniLed2024 => {
            ("mini_led_mode", "internal", "display_mini_led")
        }
    };
    let level = feature == Feature::Keyboard;
    let current = if level || mini(feature) {
        json!(setting.current)
    } else {
        json!(setting.current != 0)
    };
    let writable = status == Status::Available;
    Capability {
        id: format!("asus.{name}"),
        device: device.into(),
        kind: kind.into(),
        current,
        controller: "asus-sci".into(),
        source: "ATKACPI".into(),
        readable: true,
        verified: true,
        writable,
        restorable: writable,
        status,
        persistence: if device == "system" {
            "unknown"
        } else {
            "runtime"
        }
        .into(),
        updated_at: timestamp,
        choices: if mini(feature) {
            (0..=feature.maximum()).map(|n| n.to_string()).collect()
        } else {
            vec![]
        },
        min: level.then_some(0),
        max: level.then_some(feature.maximum().into()),
        step: level.then_some(1),
        condition: if status == Status::Blocked {
            "Run Owls in the active local console".into()
        } else {
            match feature {
                Feature::BootSound => "Play the firmware POST sound at startup.",
                Feature::McuPowersave => "Enable power saving on the embedded microcontroller.",
                Feature::LidResume => "Resume the notebook when the lid opens.",
                _ => "",
            }
            .into()
        },
        ..Default::default()
    }
}

fn telemetry(state: &mut Snapshot, cpu: Option<f64>, fans: [Option<u32>; 3]) {
    if let Some(temp) = cpu {
        state.cpu.temperature_celsius = Some(temp);
        state.sensors.push(reading(
            "cpu.temperature",
            "cpu",
            "CPU temperature",
            "temperature",
            "°C",
            "asus-sci",
            Some(temp),
        ));
    }
    let channels = [
        ("cpu-fan", "CPU fan"),
        ("gpu-fan", "GPU fan"),
        ("aux-fan", "Center fan"),
    ];
    for ((device, name), rpm) in channels.into_iter().zip(fans) {
        if let Some(value) = rpm {
            state.sensors.push(reading(
                &format!("asus.{device}"),
                device,
                name,
                "fan",
                "RPM",
                "asus-sci",
                Some(value.into()),
            ));
        }
    }
}

pub(super) fn publish(state: &mut Snapshot, sci: Sci) -> Option<Control> {
    // The alternate WMNB transport is limited to the GPU endpoints.
    if sci.interface.wmi_instance().is_some() {
        return None;
    }
    let api = &sci.interface;
    telemetry(state, api.cpu_temperature(), api.fan_speeds());
    if let Ok(Some(connected)) = api.xg_connected() {
        state.capabilities.push(Capability {
            id: "asus.egpu_connected".into(),
            kind: "gpu_egpu_connected".into(),
            device: "system".into(),
            source: "ATKACPI".into(),
            controller: "asus-sci".into(),
            current: json!(connected),
            readable: true,
            verified: true,
            status: Status::ReadOnly,
            updated_at: state.timestamp,
            ..Default::default()
        });
    }
    if let Some(mode) = api.charge_mode() {
        state.capabilities.push(Capability {
            id: "asus.charge_mode".into(),
            kind: "charge_mode".into(),
            device: "system".into(),
            source: "ATKACPI".into(),
            controller: "asus-sci".into(),
            current: json!(mode),
            readable: true,
            verified: true,
            status: Status::ReadOnly,
            updated_at: state.timestamp,
            condition: "Charger mode reported by firmware. This is not a battery charge limit."
                .into(),
            ..Default::default()
        });
    }
    let mut entries = Vec::new();
    let mut active_panel = None;
    for setting in api.settings(keyboard(&state.device.model, &state.motherboard.model)) {
        let mut cap = capability(setting, sci.status, state.timestamp);
        if cap.writable && panel(setting.feature) {
            let reason = if !*active_panel.get_or_insert_with(|| display::panel_owner().is_some()) {
                Some("Use the internal display only before changing its settings")
            } else if mini(setting.feature) && !display::sdr_panel() {
                Some("Disable Windows Advanced Color and HDR before changing Mini LED")
            } else {
                None
            };
            if let Some(reason) = reason {
                cap.status = Status::Blocked;
                cap.writable = false;
                cap.restorable = false;
                cap.condition = reason.into();
            }
        }
        if cap.writable {
            entries.push((cap.clone(), setting));
        }
        state.capabilities.push(cap);
    }
    let commands = commands::publish(state, &sci);
    (!entries.is_empty() || !commands.is_empty()).then_some(Control {
        hardware: sci.hardware,
        entries,
        commands,
    })
}

fn target(feature: Feature, value: &Value) -> Option<u32> {
    if mini(feature) || feature == Feature::Keyboard {
        return value
            .as_u64()
            .filter(|&n| n <= u64::from(feature.maximum()))
            .map(|n| n as u32);
    }
    value.as_bool().map(u32::from)
}

impl Control {
    pub(super) fn write(self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        let start = Instant::now();
        if cap.persistence == "command" {
            return self.commands.write(&self.hardware, cap, value, start);
        }
        let (_, setting) = self
            .entries
            .into_iter()
            .find(|(c, _)| c == cap)
            .ok_or_else(unsupported)?;
        let selected = target(setting.feature, value).ok_or_else(unsupported)?;
        let api = self.hardware.validate(true)?;
        if !graphics::local_console()
            || (panel(setting.feature) && display::panel_owner().is_none())
            || (mini(setting.feature) && !display::sdr_panel())
            || start.elapsed() >= Duration::from_secs(1)
        {
            return Err(Failure::new(
                6,
                "Check the active console, internal display and HDR mode before retrying",
            ));
        }
        api.set(setting, selected, start).map_err(|e| match e {
            Error::Changed => Failure::new(6, "ASUS setting changed or expired. Preview again"),
            Error::Denied => Failure::new(4, "ASUS System Control Interface access denied"),
            Error::Rejected => unsupported(),
            _ => Failure::new(
                12,
                "ASUS setting could not be verified. Check the hardware before retrying",
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skip_known_hid_keyboards() {
        assert!(!keyboard("ROG Strix SCAR", "G123"));
        assert!(!keyboard("ROG Zephyrus", "GA402"));
        assert!(!keyboard("ROG", "GU605M"));
        assert!(!keyboard("GU604VI", "GU604VI"));
        assert!(!keyboard("GV302XV", "GV302XV"));
        assert!(!keyboard("G614JIR", "G614JIR"));
    }
    #[test]
    fn system_switches_are_reversible_boolean_capabilities_without_panel_dependency() {
        for (feature, kind) in [
            (Feature::BootSound, "boot_sound"),
            (Feature::McuPowersave, "mcu_powersave"),
            (Feature::LidResume, "lid_resume"),
        ] {
            let setting = Setting {
                feature,
                current: 0,
            };
            let cap = capability(setting, Status::Available, 0);
            assert_eq!(cap.id, format!("asus.{kind}"));
            assert_eq!(cap.kind, kind);
            assert_eq!(cap.device, "system");
            assert_eq!(cap.current, false);
            assert!(cap.writable && cap.restorable && !panel(feature));
            assert!(!capability(setting, Status::ReadOnly, 0).writable);
            assert_eq!(target(feature, &json!(true)), Some(1));
            assert_eq!(target(feature, &json!(1)), None);
        }
    }
    #[test]
    fn capabilities_and_values_use_the_correct_physical_type() {
        let old = capability(
            Setting {
                feature: Feature::MiniLed,
                current: 0,
            },
            Status::ReadOnly,
            0,
        );
        assert_eq!(old.choices, ["0", "1"]);
        assert!(!old.writable && !old.restorable);
        let new = capability(
            Setting {
                feature: Feature::MiniLed2024,
                current: 2,
            },
            Status::Available,
            0,
        );
        assert_eq!(new.choices, ["0", "1", "2"]);
        assert_eq!(new.current, 2);
        let od = capability(
            Setting {
                feature: Feature::Overdrive,
                current: 1,
            },
            Status::Available,
            0,
        );
        assert_eq!(od.current, true);
        assert!(od.restorable && od.writable);
        assert_eq!(target(Feature::Keyboard, &json!(4)), None);
        assert_eq!(target(Feature::MiniLed, &json!(2)), None);
        assert_eq!(target(Feature::Lightbar, &json!(1)), None);
        assert_eq!(target(Feature::AutomaticBrightness, &json!(true)), Some(1));
    }
    #[test]
    fn fan_slots_remain_independent_and_missing_is_not_stopped() {
        let mut state = Snapshot::default();
        telemetry(&mut state, Some(55.), [None, Some(0), Some(2600)]);
        assert_eq!(state.cpu.temperature_celsius, Some(55.));
        assert_eq!(state.sensors.len(), 3);
        assert_eq!(state.sensors[1].device, "gpu-fan");
        assert_eq!(state.sensors[1].value, Some(0.));
        assert_eq!(state.sensors[2].device, "aux-fan");
    }
}
