//! Fixed telemetry and layouts shared by the renderer test and snapshot example.
use super::history::History;
use crate::core::{Capability, Sensor, Snapshot, Status};
use serde_json::json;

// Page and theme. The panel itself supplies the size.
pub const PREVIEWS: [(&str, &str); 3] = [
    ("overview", "light"),
    ("monitoring", "light"),
    ("settings", "dark"),
];

/// Simulate both adapters for the graphics panel without initializing a GPU.
pub fn add_graphics(state: &mut Snapshot) {
    state.gpu.push(crate::core::Gpu {
        id: "igpu".into(),
        vendor: "Intel".into(),
        model: "Simulated iGPU".into(),
        state: "active".into(),
        ..Default::default()
    });
    let mode = Capability {
        id: "asus.gpu.mode".into(),
        kind: "gpu_switch".into(),
        device: "system".into(),
        controller: "asus-nb-wmi".into(),
        status: Status::Available,
        readable: true,
        writable: true,
        verified: true,
        current: json!("hybrid"),
        choices: ["eco", "hybrid", "discrete", "auto"]
            .map(str::to_owned)
            .into(),
        ..Default::default()
    };
    state.capabilities.push(mode);
    for (kind, current) in [
        ("gpu_mux", json!("hybrid")),
        ("gpu_dgpu_disable", json!(false)),
    ] {
        state.capabilities.push(Capability {
            kind: kind.into(),
            device: "system".into(),
            controller: "asus-nb-wmi".into(),
            current,
            readable: true,
            status: Status::ReadOnly,
            ..Default::default()
        });
    }
}

/// Simulate the Windows tray before UAC consent, without invoking the OS.
pub fn local_rog(state: &mut Snapshot) {
    state.service = "local".into();
    state.simulated = false;
    state.device.kind = "laptop".into();
    state.device.os = "Windows".into();
    state.device.model = "ROG_Zephyrus_M16_GU604VI".into();
    state.motherboard.model = "GU604VI".into();
    state.capabilities.retain(|c| c.kind == "gpu_switch");
    let cap = &mut state.capabilities[0];
    cap.controller = "asus-sci".into();
    cap.source = "ATKACPI".into();
    cap.writable = false;
    cap.status = Status::ReadOnly;
}

fn rog_command(kind: &str, device: &str, source: &str) -> Capability {
    Capability {
        id: format!("asus.{kind}"),
        device: device.into(),
        kind: kind.into(),
        source: source.into(),
        controller: "asus-sci".into(),
        status: Status::Available,
        verified: true,
        writable: true,
        persistence: "command".into(),
        ..Default::default()
    }
}

/// A Windows laptop with only the default power plan, no per-pack
/// information, and separate firmware and keyboard transports.
pub fn rog_tray(state: &mut Snapshot, authorized: bool) {
    local_rog(state);
    state.desktop_controls = authorized;
    state.batteries.clear();
    state.capabilities.extend([
        Capability {
            choices: ["silent", "balanced", "turbo"].map(str::to_owned).into(),
            ..rog_command("thermal_profile", "system", "AsusAtkWmi_WMNB")
        },
        Capability {
            min: Some(0),
            max: Some(3),
            step: Some(1),
            ..rog_command("keyboard_backlight", "keyboard", "HID")
        },
        Capability {
            choices: crate::core::safety::ROG_EFFECTS.map(str::to_owned).into(),
            ..rog_command("rgb_effect", "keyboard", "HID")
        },
        rog_command("rgb_color", "keyboard", "HID"),
    ]);
    for cap in &mut state.capabilities {
        cap.status = if authorized {
            Status::Available
        } else {
            Status::ReadOnly
        };
        cap.writable = authorized;
    }
    state.capabilities.push(Capability {
        id: "windows.power_scheme".into(),
        device: "system".into(),
        kind: "performance_profile".into(),
        controller: "Windows Power API".into(),
        source: "PowerGetActiveScheme".into(),
        status: Status::ReadOnly,
        choices: vec!["balanced".into()],
        current: json!("balanced"),
        readable: true,
        verified: true,
        ..Default::default()
    });
}

/// A white keyboard still offers all four brightness levels.
pub fn rog_backlight(state: &mut Snapshot) {
    rog_tray(state, true);
    state.device.model = "ROG Zephyrus M16".into();
    state.motherboard.model = "GU603HM".into();
    state
        .capabilities
        .retain(|cap| !cap.kind.starts_with("rgb_"));
}

/// A matching M16 with a responsive ATK device but no thermal presence flag.
pub fn rog_compatibility(state: &mut Snapshot) {
    rog_tray(state, true);
    let cap = state
        .capabilities
        .iter_mut()
        .find(|cap| cap.kind == "thermal_profile")
        .unwrap();
    cap.source = "ATKACPI".into();
    cap.condition = crate::core::safety::ROG_UNCONFIRMED.into();
}

/// Exercise one-way Windows controls with no assumed current values.
pub fn flow_power(state: &mut Snapshot) {
    state.simulated = false;
    state.service = "local".into();
    state.desktop_controls = true;
    state.device.model = "ROG Flow X13 GV302XV".into();
    state.device.kind = "laptop".into();
    state.device.os = "Windows".into();
    state.motherboard.model = "GV302XV".into();
    let command = Capability {
        choices: ["silent", "balanced", "turbo"].map(str::to_owned).into(),
        ..rog_command("thermal_profile", "system", "ATKACPI")
    };
    state.capabilities.push(command.clone());
    for (rail, min, max) in [
        ("ppt_pl1_spl", 15, 55),
        ("ppt_pl2_sppt", 25, 60),
        ("ppt_pl3_fppt", 35, 65),
    ] {
        state.capabilities.push(Capability {
            kind: "cpu_power_limit".into(),
            id: format!("asus.{rail}"),
            device: rail.into(),
            min: Some(min),
            max: Some(max),
            step: Some(1),
            unit: "W".into(),
            choices: Vec::new(),
            ..command.clone()
        });
    }
}

/// Apply the tray reference layout to the synthetic laptop snapshot.
pub fn quick_panel(s: &mut Snapshot, history: &mut History, hot: bool) {
    s.device.model = "Zephyrus M16".into();
    s.device.kind = "laptop".into();
    let (cpu, gpu) = if hot { (95., 85.) } else { (48., 42.) };
    *history = telemetry(s, cpu, gpu, true);
    add_graphics(s);
    laptop_controls(s);
    for cap in &mut s.capabilities {
        match cap.kind.as_str() {
            "performance_profile" => {
                cap.choices = ["quiet", "balanced", "performance"]
                    .map(str::to_owned)
                    .into();
            }
            "display_refresh_rate" => {
                cap.current = json!(240);
                cap.choices = ["60", "120", "240"].map(str::to_owned).into();
            }
            _ => (),
        }
    }
    s.capabilities.push(Capability {
        id: "simulated.keyboard_backlight".into(),
        device: "keyboard".into(),
        kind: "keyboard_backlight".into(),
        controller: "simulator".into(),
        status: Status::Available,
        current: json!(2),
        min: Some(0),
        max: Some(3),
        step: Some(1),
        unit: "level".into(),
        verified: true,
        readable: true,
        writable: true,
        ..Default::default()
    });
}

pub fn sample() -> Result<(Snapshot, History), serde_json::Error> {
    let mut snap: Snapshot = serde_json::from_value(json!({
        "device": {"vendor": "ASUS","model":"ROG Zephyrus","os":"Linux"},
        "motherboard": {"vendor":"ASUS","model":"ROG simulation board","bios":"SIM-1"},
        "simulated":true, "ac_connected":true, "service":"ready",
        "cpu":{"model":"Simulated 8-core CPU","frequency_mhz":3200,"temperature_celsius":46.5,"utilization_percent":12.5,"power_watts":32.4},
        "gpu":[{"id":"gpu","vendor":"NVIDIA","model":"Simulated GPU","state":"active","temperature_celsius":42,"utilization_percent":8,"power_watts":18.2}],
        "memory":{"total_bytes":34359738368_u64,"available_bytes":21474836480_u64,"utilization_percent":37.5},
        "batteries":[{"id":"BAT0","model":"Simulated battery","status":"Charging","percent":72.0,
            "full_wh":85.5,"design_wh":90.0,"cycles":124,"health_percent":95.0}],
        "profile":"balanced", "revision":42,
        "profiles":["balanced","gaming","silent"],
        "capabilities":[
            {"kind":"fan_curve","status":"read_only"},
            {"kind":"rgb_effect","status":"read_only"},
            {"kind":"touchpad","status":"read_only"},
            {"kind":"display_refresh_rate","status":"read_only"}
        ]
    }))?;
    snap.capabilities.push(Capability {
        id: "mode".into(),
        current: json!("balanced"),
        kind: "performance_profile".into(),
        device: "system".into(),
        controller: "simulator".into(),
        status: Status::Available,
        choices: ["quiet", "balanced", "performance", "turbo", "custom"]
            .map(str::to_owned)
            .into(),
        readable: true,
        writable: true,
        verified: true,
        ..Default::default()
    });
    let history = telemetry(&mut snap, 46.5, 42., false);
    Ok((snap, history))
}

fn telemetry(snap: &mut Snapshot, cpu: f64, gpu: f64, fan: bool) -> History {
    let mut history = History::default();
    for i in 0..=60 {
        snap.timestamp = 100_000_000 + i * 1_000;
        snap.sensors = [("cpu", "CPU Package", cpu, 3.), ("gpu", "GPU", gpu, 1.8)]
            .into_iter()
            .map(|(id, name, temp, range)| Sensor {
                name: name.into(),
                id: id.into(),
                device: id.into(),
                kind: "temperature".into(),
                unit: "°C".into(),
                status: "valid".into(),
                source: "mock".into(),
                min: Some(temp - range),
                max: Some(temp + range),
                average: Some(temp),
                value: Some(
                    temp + range
                        * (0.58 * ((i as f64 - 60.) * range / 9.).sin()
                            + 0.31 * ((i as f64 - 60.) * range / 4.).sin()
                            + 0.11 * ((i as f64 - 60.) * range).sin()),
                ),
                ..Default::default()
            })
            .collect();
        snap.cpu.temperature_celsius = snap.sensors[0].value;
        snap.gpu[0].temperature_celsius = snap.sensors[1].value;
        if fan {
            let t = i as f64 - 60.;
            snap.sensors.push(Sensor {
                id: "cpu-fan.rpm".into(),
                device: "cpu-fan".into(),
                name: "CPU Fan".into(),
                kind: "fan".into(),
                value: Some((2100. + 115. * (t / 6.).sin() + 35. * (t / 2.).sin()).round()),
                unit: "RPM".into(),
                status: "valid".into(),
                source: "mock".into(),
                timestamp: snap.timestamp,
                ..Default::default()
            });
        }
        history.push(snap);
    }
    history
}

/// Exercise the ThinkPad-specific labels and control layout using synthetic data.
pub fn thinkpad(s: &mut Snapshot) {
    s.device.vendor = "LENOVO".into();
    s.device.model = "ThinkPad".into();
    s.motherboard.vendor = "LENOVO".into();
    s.motherboard.model = "Simulated board".into();
    s.batteries[0].start = Some(40);
    s.batteries[0].end = Some(80);
    s.capabilities.clear();
    let cap = |kind: &str, device: &str, current| Capability {
        id: format!("thinkpad_acpi.{kind}"),
        kind: kind.into(),
        device: device.into(),
        current,
        controller: "thinkpad_acpi".into(),
        status: Status::Available,
        readable: true,
        writable: true,
        verified: true,
        ..Default::default()
    };
    s.capabilities.extend([
        Capability {
            min: Some(0),
            max: Some(100),
            step: Some(1),
            unit: "%".into(),
            ..cap("battery_charge_limit", "BAT0", json!(80))
        },
        Capability {
            min: Some(0),
            max: Some(100),
            step: Some(1),
            ..cap("battery_charge_threshold", "BAT0", json!([40, 80]))
        },
        cap("battery_pause", "BAT0", json!(false)),
        cap("battery_full", "BAT0", json!(false)),
        Capability {
            source: "drm".into(),
            condition: "Requires matching DRM and ThinkPad LCD shadow states.".into(),
            ..cap("display_privacy_guard", "internal", json!(false))
        },
        cap("trackpoint", "trackpoint", json!(true)),
        Capability {
            source: "hwmon".into(),
            choices: vec!["auto".into()],
            ..cap("fan_mode", "system", json!("manual"))
        },
        Capability {
            id: "think-lmi.gpu.mode".into(),
            controller: "think-lmi".into(),
            source: "firmware-attributes".into(),
            choices: vec!["hybrid".into(), "discrete".into()],
            ..cap("gpu_switch", "system", json!("hybrid"))
        },
    ]);
    for (key, choices) in [
        ("FnCtrlKeySwap", &["Disable", "Enable"][..]),
        ("KeyboardBeep", &["Disable", "Enable"]),
        ("CPUPowerManagement", &["Automatic", "Disable"]),
        ("StartupOptionKeys", &["Enable", "Disable"]),
        ("FnKeyAsPrimary", &["Enable", "Disable"]),
        ("FnLock", &["Disable", "Enable"]),
        ("AlwaysOnUSB", &["Enable", "Disable"]),
        ("ChargeInBatteryMode", &["Disable", "Enable"]),
        ("WakeOnLAN", &["Disable", "ACOnly", "ACandBattery"]),
        (
            "AdaptiveThermalManagementBattery",
            &["Balanced", "MaximizePerformance"],
        ),
    ] {
        s.capabilities.push(Capability {
            id: format!("think-lmi.{key}"),
            source: "firmware-attributes".into(),
            controller: "think-lmi".into(),
            reboot: true,
            choices: choices.iter().map(|v| v.to_string()).collect(),
            ..cap("firmware", key, json!(choices[0]))
        });
    }
}

/// Display an active full charge without starting a task or a recovery file.
pub fn temporary_charge(s: &mut Snapshot) {
    let pack = &mut s.batteries[0];
    pack.remaining_wh = Some(61.56);
    pack.power_watts = Some(24.5);
    pack.start = Some(99);
    pack.end = Some(100);
    for cap in s
        .capabilities
        .iter_mut()
        .filter(|cap| cap.device == pack.id)
    {
        if cap.kind == "battery_full" {
            cap.source = "service".into();
            cap.current = json!(true);
            cap.charge_restore = Some(crate::core::ChargeRestore {
                start: Some(40),
                end: 80,
                deadline_ms: Some(s.timestamp + 90 * 60_000),
            });
        } else if matches!(
            cap.kind.as_str(),
            "battery_charge_threshold" | "battery_charge_limit"
        ) {
            cap.current = if cap.kind == "battery_charge_threshold" {
                json!([99, 100])
            } else {
                json!(100)
            };
            cap.writable = false;
            cap.status = Status::ReadOnly;
            cap.condition = "Restore temporary full charge first".into();
        }
    }
}

/// Session display changes and machine controls can coexist on both laptops.
pub fn laptop_controls(s: &mut Snapshot) {
    s.capabilities.retain(|c| c.kind != "display_refresh_rate");
    let cap = |kind: &str, device: &str, controller: &str, current| Capability {
        id: format!("{controller}.{kind}"),
        kind: kind.into(),
        device: device.into(),
        controller: controller.into(),
        status: Status::Available,
        readable: true,
        writable: true,
        verified: true,
        current,
        ..Default::default()
    };
    s.capabilities.extend([
        Capability {
            source: "backlight".into(),
            unit: "%".into(),
            choices: (1..=100).map(|v| v.to_string()).collect(),
            ..cap(
                "display_brightness",
                "internal",
                "intel_backlight",
                json!(75),
            )
        },
        Capability {
            source: "org.gnome.Mutter.DisplayConfig".into(),
            unit: "Hz".into(),
            choices: ["60", "120", "165"].map(str::to_owned).into(),
            ..cap("display_refresh_rate", "internal", "GNOME", json!(120))
        },
    ]);
    if s.device.vendor == "ASUS" {
        s.batteries[0].end = Some(80);
        s.capabilities.extend([
            Capability {min:Some(1),max:Some(100),step:Some(1),unit:"%".into(),
              condition:"Single battery. Readback uses the driver cache. Firmware telemetry unavailable.".into(),
              ..cap("battery_charge_limit","BAT0","asus-wmi",json!(80))},
            Capability{source:"service".into(),..cap("battery_full","BAT0","asus-wmi",json!(false))},
        ]);
        for kind in ["boot_sound", "mcu_powersave", "lid_resume"] {
            s.capabilities.push(cap(
                kind,
                "system",
                "asus-armoury",
                json!(kind != "boot_sound"),
            ));
        }
        s.capabilities.push(cap(
            "display_panel_overdrive",
            "internal",
            "asus-armoury",
            json!(true),
        ));
        s.capabilities.push(Capability {
            choices: ["0", "1", "2"].map(str::to_owned).into(),
            ..cap("display_mini_led", "internal", "asus-armoury", json!(1))
        });
    }
}

/// A desktop with three identified PWM headers and an opted-in Aura session.
pub fn strix(s: &mut Snapshot) {
    s.device.vendor = "ASUS".into();
    s.device.kind = "desktop".into();
    s.device.model = "ROG STRIX".into();
    s.motherboard.vendor = "ASUS".into();
    s.motherboard.model = "ROG STRIX B550-I GAMING".into();
    s.batteries.clear();
    s.controllers = ["ASUS ROG STRIX", "nct6798", "OpenRGB"]
        .map(str::to_owned)
        .into();
    s.capabilities.clear();
    let cap = |device: &str, kind: &str, current, choices: &[&str]| Capability {
        id: format!("asus.strix.{device}.{kind}"),
        device: device.into(),
        kind: kind.into(),
        current,
        controller: "NCT6798".into(),
        source: "nct6775".into(),
        status: Status::Available,
        readable: true,
        writable: true,
        verified: true,
        choices: choices.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    for (device, kind, name, value, unit) in [
        ("cpu-fan", "fan", "CPU Fan", 1250., "RPM"),
        ("chassis-fan-1", "fan", "Chassis Fan 1", 940., "RPM"),
        ("aio-pump", "pump", "AIO Pump", 2210., "RPM"),
        ("motherboard", "temperature", "VRM", 52., "°C"),
        ("motherboard", "voltage", "CPU Core", 1.168, "V"),
        ("motherboard", "current", "CPU", 21.37, "A"),
    ] {
        s.sensors.push(Sensor {
            id: format!("{device}.{kind}"),
            device: device.into(),
            kind: kind.into(),
            name: name.into(),
            value: Some(value),
            unit: unit.into(),
            source: if device == "motherboard" {
                "asusec"
            } else {
                "nct6798"
            }
            .into(),
            status: "valid".into(),
            ..Default::default()
        });
        if device == "motherboard" {
            continue;
        }
        let pump = kind == "pump";
        let (control, preset, condition) = if pump {
            (
                "pump_mode",
                "boost",
                "Set all AIO pump curve targets to 100%. Check actual PWM and RPM separately",
            )
        } else {
            (
                "fan_curve",
                "airflow",
                "Raise duty only at existing Smart Fan IV points",
            )
        };
        s.capabilities.push(Capability {
            condition: condition.into(),
            ..cap(device, control, json!("auto"), &[preset])
        });
        s.capabilities.push(Capability {
            writable: false,
            status: Status::ReadOnly,
            ..cap(
                device,
                &format!("{kind}_pwm"),
                json!(if pump { 208 } else { 104 }),
                &[],
            )
        });
    }
    for mut control in [
        cap(
            "motherboard",
            "rgb_effect",
            json!("static"),
            &["static", "breathing", "rainbow", "off"],
        ),
        cap("motherboard", "rgb_color", json!("#66C8BA"), &[]),
    ] {
        control.controller = "OpenRGB".into();
        control.source = "OpenRGB SDK".into();
        control.id = format!("asus.motherboard.{}", control.kind);
        s.capabilities.push(control);
    }
}
