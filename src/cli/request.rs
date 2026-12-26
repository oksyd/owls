use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::core::{Action, Change, Failure, Request};
use serde_json::{Value, json};

use crate::cli::args::*;

fn read_profile(file: &Path) -> Result<String, Failure> {
    // Only the TOML payload crosses the privilege boundary.
    const LIMIT: u64 = 64 * 1024;
    if !file.is_file() {
        return Err(Failure::new(2, "Expected a readable profile file"));
    }
    let mut text = String::new();
    File::open(file)
        .and_then(|file| file.take(LIMIT + 1).read_to_string(&mut text))
        .map_err(|err| Failure::new(1, format!("Cannot read profile: {err}")))?;
    if text.len() as u64 > LIMIT {
        return Err(Failure::new(2, "Profile exceeds 64 KiB"));
    }
    Ok(text)
}

pub fn build(cmd: &Command, opts: &Options) -> Result<Request, Failure> {
    let set = |kind: &str, value: Value| Action::Set {
        change: Change {
            kind: kind.into(),
            value,
            device: opts.device.clone(),
        },
    };
    let limit = |kind, value: &Option<u16>| {
        set(
            kind,
            value.map(Value::from).unwrap_or_else(|| json!("default")),
        )
    };
    let switch = |kind, toggle: &Toggle| match toggle {
        Toggle::Enable => set(kind, json!(true)),
        Toggle::Disable => set(kind, json!(false)),
        Toggle::Status => Action::Status,
    };
    let action = match cmd {
        Command::Probe => Action::Probe,
        Command::System {
            action: Some(system),
        } => match system {
            System::Thermal(mode) => set("thermal_profile", json!(mode)),
            System::List => Action::Status,
            System::BootSound { action } => switch("boot_sound", action),
            System::McuPowersave { action } => switch("mcu_powersave", action),
            System::LidResume { action } => switch("lid_resume", action),
        },
        Command::Display {
            action: Some(Display::Brightness { percent }),
        } => set("display_brightness", json!(percent)),
        Command::Mode { mode: Some(name) } if name != "list" => {
            set("performance_profile", json!(name))
        }
        Command::Cpu {
            action: Some(Cpu::Boost { action }),
        } => switch("cpu_boost", action),
        Command::Cpu {
            action: Some(Cpu::Limit(value)),
        } => limit("cpu_power_limit", value),
        Command::Cpu {
            action: Some(Cpu::Reset),
        } => set("cpu_boost", json!("default")),
        Command::Gpu { action: Some(gpu) } => match gpu {
            Gpu::Limit(value) => limit("gpu_power_limit", value),
            Gpu::Temperature(value) => limit("gpu_temperature_target", value),
            Gpu::Processes => Action::GpuProcesses,
            Gpu::Eco => set("gpu_switch", json!("eco")),
            Gpu::Hybrid => set("gpu_switch", json!("hybrid")),
            Gpu::Discrete => set("gpu_switch", json!("discrete")),
            Gpu::Auto => set("gpu_switch", json!("auto")),
            _ => Action::Status,
        },
        Command::Pump {
            view: Some(Pump::Boost),
        } => set("pump_mode", json!("boost")),
        Command::Pump {
            view: Some(Pump::Auto),
        } => set("pump_mode", json!("auto")),
        Command::Fan {
            action: Some(Fan::Custom),
        } => set("fan_mode", json!("custom")),
        Command::Fan {
            action: Some(Fan::Auto | Fan::Curve(Curve::Reset)),
        } => set("fan_curve", json!("auto")),
        Command::Fan {
            action: Some(Fan::Curve(Curve::Apply { name })),
        } => set("fan_curve", json!(name)),
        Command::Fan {
            action: Some(Fan::Curve(Curve::Show { name })),
        } => Action::CurveShow { name: name.clone() },
        Command::Battery {
            action: Some(battery),
        } => match battery {
            Battery::Limit { end } => set("battery_charge_limit", json!(end)),
            Battery::Threshold { start, end } if start >= end => {
                return Err(Failure::new(2, "Expected START < END"));
            }
            Battery::Threshold { start, end } => {
                set("battery_charge_threshold", json!([start, end]))
            }
            Battery::Pause => set("battery_pause", json!(true)),
            Battery::Resume => set("battery_pause", json!(false)),
            Battery::Full => set("battery_full", json!(true)),
            Battery::Restore => set("battery_full", json!(false)),
            Battery::List | Battery::Health => Action::Status,
        },
        Command::Light {
            action: Some(light),
        } => match light {
            Light::List => Action::Status,
            Light::Bar { action } => switch("rgb_lightbar", action),
            Light::Thinklight { action } => switch("keyboard_thinklight", action),
            Light::On if opts.device.as_deref() == Some("motherboard") => {
                set("rgb_effect", json!("static"))
            }
            Light::Off if opts.device.as_deref() == Some("motherboard") => {
                set("rgb_effect", json!("off"))
            }
            Light::On => set("keyboard_backlight", json!("on")),
            Light::Off => set("keyboard_backlight", json!(0)),
            Light::Brightness { level } => set("keyboard_backlight", json!(level)),
            Light::Effect { name } => set("rgb_effect", json!(name)),
            Light::Color { rgb } => set("rgb_color", json!(rgb)),
        },
        Command::Display {
            action: Some(Display::Refresh { hz }),
        } => set("display_refresh_rate", json!(hz)),
        Command::Display {
            action: Some(Display::MiniLed { mode }),
        } => set("display_mini_led", json!(mode)),
        Command::Display {
            action: Some(Display::Overdrive { action }),
        } => switch("display_panel_overdrive", action),
        Command::Display {
            action: Some(Display::PrivacyGuard { action }),
        } => switch("display_privacy_guard", action),
        Command::Display {
            action: Some(Display::AutoBrightness { action }),
        } => switch("display_auto_brightness", action),
        Command::Input {
            action: Some(Input::Trackpoint(action)),
        } => match action {
            TrackPoint::Status => Action::Status,
            TrackPoint::Enable => set("trackpoint", json!(true)),
            TrackPoint::Disable => set("trackpoint", json!(false)),
            TrackPoint::Sensitivity { level } => set("trackpoint_sensitivity", json!(level)),
            TrackPoint::Speed { level } => set("trackpoint_speed", json!(level)),
            TrackPoint::Scroll { action } => switch("trackpoint_scroll", action),
            TrackPoint::PressToSelect { action } => switch("trackpoint_press_to_select", action),
        },
        Command::Input {
            action: Some(Input::Touchpad { action }),
        } => switch("touchpad", action),
        Command::Profile {
            action: Some(profile),
        } => match profile {
            Profile::Show { name } | Profile::Export { name, .. } => {
                Action::ProfileShow { name: name.clone() }
            }
            Profile::Apply { name } => Action::ProfileApply { name: name.clone() },
            Profile::Import { file } => Action::ProfileImport {
                toml: read_profile(file)?,
            },
            Profile::Delete { name } => Action::ProfileDelete { name: name.clone() },
            Profile::List => Action::Status,
        },
        Command::Automation { action: Some(cmd) } => {
            let name = match cmd {
                Automation::Enable => Some("enable"),
                Automation::Disable => Some("disable"),
                Automation::Pause => Some("pause"),
                Automation::Resume => Some("resume"),
                _ => None,
            };
            name.map_or(Action::Status, |s| Action::Automation { command: s.into() })
        }
        Command::Alert {
            action: Some(Alert::Test),
        } => Action::AlertTest,
        Command::Firmware {
            action: Some(Firmware::Set { key, value }),
        } => {
            if opts.device.as_ref().is_some_and(|id| id != key) {
                return Err(Failure::new(2, "The firmware key and --device disagree"));
            }
            Action::Set {
                change: Change {
                    kind: "firmware".into(),
                    device: Some(key.clone()),
                    value: json!(value),
                },
            }
        }
        _ => Action::Status,
    };
    if opts.device.is_some() && !matches!(action, Action::Status | Action::Set { .. }) {
        return Err(Failure::new(
            2,
            "This operation cannot target a single device",
        ));
    }
    let mut request = Request::new(action);
    request.dry_run = opts.dry_run;
    request.confirmed = opts.yes && !matches!(cmd, Command::Firmware { .. } | Command::Gpu { .. });
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(args: &str) -> Result<Request, Failure> {
        let cli =
            Cli::try_parse_from(std::iter::once("owls").chain(args.split_whitespace())).unwrap();
        build(&cli.command.unwrap_or_default(), &cli.options)
    }

    #[test]
    fn laptop_commands_preserve_value_types_and_query_semantics() {
        for (args, kind, value) in [
            ("cpu reset", "cpu_boost", json!("default")),
            ("cpu limit 35", "cpu_power_limit", json!(35)),
            ("gpu limit default", "gpu_power_limit", json!("default")),
            ("gpu temperature 80", "gpu_temperature_target", json!(80)),
            ("fan custom", "fan_mode", json!("custom")),
            ("system thermal silent", "thermal_profile", json!("silent")),
            (
                "input trackpoint sensitivity 120",
                "trackpoint_sensitivity",
                json!(120),
            ),
            ("input trackpoint speed 80", "trackpoint_speed", json!(80)),
            (
                "input trackpoint press-to-select enable",
                "trackpoint_press_to_select",
                json!(true),
            ),
            ("input trackpoint disable", "trackpoint", json!(false)),
            (
                "light thinklight enable",
                "keyboard_thinklight",
                json!(true),
            ),
            ("light bar disable", "rgb_lightbar", json!(false)),
            ("display mini-led 2", "display_mini_led", json!(2)),
            (
                "display overdrive enable",
                "display_panel_overdrive",
                json!(true),
            ),
            (
                "display auto-brightness disable",
                "display_auto_brightness",
                json!(false),
            ),
        ] {
            let request = request(&format!("{args} --dry-run --device target")).unwrap();
            assert!(request.dry_run);
            let Action::Set { change } = request.action else {
                panic!("{args}")
            };
            assert_eq!(change.device.as_deref(), Some("target"));
            assert_eq!((change.kind.as_str(), change.value), (kind, value));
        }
        for cmd in [
            "display mini-led 3",
            "gpu limit -1",
            "cpu limit 9.5",
            "gpu temperature 65536",
            "input trackpoint speed 256",
            "input trackpoint sensitivity -1",
        ] {
            assert!(
                Cli::try_parse_from(std::iter::once("owls").chain(cmd.split_whitespace())).is_err()
            );
        }
    }

    #[test]
    fn reads_do_not_generate_actions() {
        for args in [
            "",
            "mode",
            "input trackpoint status",
            "input trackpoint press-to-select status",
            "display overdrive status",
            "display auto-brightness status",
            "light thinklight status",
            "light bar status",
            "mode list",
            "battery health",
            "cpu boost status",
            "gpu status",
            "board fans",
            "fan curve list",
            "input touchpad status",
            "automation history",
            "doctor",
        ] {
            assert_eq!(request(args).unwrap().action, Action::Status, "{args}");
        }
    }

    #[test]
    fn preserve_device_and_validate_thresholds() {
        let preview = request("battery threshold 40 80 --device BAT1 --dry-run").unwrap();
        assert_eq!(
            preview.action,
            Action::Set {
                change: Change {
                    kind: "battery_charge_threshold".into(),
                    device: Some("BAT1".into()),
                    value: json!([40, 80]),
                }
            }
        );
        assert!(preview.dry_run);
        assert_eq!(request("battery threshold 80 80").unwrap_err().code, 2);
        assert_eq!(
            request("profile apply gaming --device BAT0")
                .unwrap_err()
                .code,
            2
        );
    }

    #[test]
    fn session_scroll_and_installed_windows_scheme_keep_exact_targets() {
        assert_eq!(
            request("input trackpoint scroll status").unwrap().action,
            Action::Status
        );
        for (command, kind, value) in [
            (
                "input trackpoint scroll enable",
                "trackpoint_scroll",
                json!(true),
            ),
            (
                "input trackpoint scroll disable",
                "trackpoint_scroll",
                json!(false),
            ),
            (
                "mode scheme-0123456789abcdef0123456789abcdef",
                "performance_profile",
                json!("scheme-0123456789abcdef0123456789abcdef"),
            ),
        ] {
            let change = Change {
                kind: kind.into(),
                device: None,
                value,
            };
            assert_eq!(request(command).unwrap().action, Action::Set { change });
        }
    }

    #[test]
    fn yes_never_confirms_firmware() {
        assert!(
            !request("firmware set wake-on-lan enabled --yes")
                .unwrap()
                .confirmed
        );
    }

    #[test]
    fn graphics_aliases_keep_canonical_values_and_require_preflight() {
        for (alias, mode) in [
            ("standard", "hybrid"),
            ("ultimate", "discrete"),
            ("optimized", "auto"),
            ("eco", "eco"),
        ] {
            let req = request(&format!("gpu {alias} --yes")).unwrap();
            assert!(!req.confirmed);
            assert_eq!(req.action, request(&format!("gpu {mode}")).unwrap().action);
            let Action::Set { change } = req.action else {
                panic!()
            };
            assert_eq!(change.kind, "gpu_switch");
            assert_eq!(change.value, mode);
        }
        assert_eq!(
            request("gpu processes").unwrap().action,
            Action::GpuProcesses
        );
    }
}
