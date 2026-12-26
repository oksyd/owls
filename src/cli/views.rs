//! Project a single cached snapshot into command-specific, versioned CLI fields.
use std::collections::BTreeSet;

use crate::core::guidance::{self, Access};
use crate::core::{Capability, Failure, Snapshot, Status};
use serde_json::{Value, json};

use crate::cli::args::*;

fn cooling(s: &Snapshot, kind: &str) -> Vec<Value> {
    s.sensors
        .iter()
        .filter(|r| r.kind == kind)
        .map(|r| {
            let control = s.capabilities.iter().find(|c| {
                matches!(c.kind.as_str(), "fan_curve" | "pump_mode")
                    && (c.device == r.device || c.device == r.id)
            });
            let curve = control.and_then(|c| c.current.as_str());
            let mode = curve.map(|v| {
                if v == "auto" || kind == "pump" || control.is_some_and(|c| !c.verified) {
                    v
                } else {
                    "curve"
                }
            });
            json!({
                "id": control.map_or(&r.id, |c| &c.device), "name": r.name,
                "rpm": r.value, "mode": mode, "curve": curve.filter(|_| mode==Some("curve")),
                "status": r.status, "source": r.source, "timestamp":r.timestamp
            })
        })
        .collect()
}

pub(super) fn graphics(body: &mut Value, s: &Snapshot) {
    let capability = |kind: &str| s.capabilities.iter().find(|c| c.kind == kind);
    let current = |kind: &str| capability(kind).and_then(|c| c.current.as_str());
    let mode = current("gpu_switch");
    let pending = capability("gpu_pending");
    let policy = current("gpu_policy").or(match mode {
        Some("hybrid" | "eco" | "discrete") => Some("manual"),
        Some("auto") => Some("auto"),
        _ => None,
    });
    if capability("gpu_switch").is_none() && pending.is_none() && policy.is_none() {
        return;
    }
    // A simulator may report "auto" in the mode field. That value describes
    // a strategy and never proves which GPU is actually driving the display.
    if capability("gpu_switch").is_some_and(crate::core::safety::thinkpad_graphics) {
        body["gpu_firmware"] = json!(true);
    }
    body["gpu_mode"] = json!(mode.filter(|mode| *mode != "auto"));
    body["gpu_policy"] = json!(policy);
    if let Some(cap) = capability("gpu_policy").filter(|c| !c.condition.is_empty()) {
        body["gpu_policy_reason"] = json!(cap.condition);
    }
    body["gpu_pending"] = json!(current("gpu_pending"));
    body["gpu_reboot_required"] = json!(pending.is_some_and(|c| c.reboot));
    if let Some(cap) = pending.filter(|c| !c.reboot && !c.condition.is_empty()) {
        body["gpu_pending_reason"] = json!(cap.condition);
    }
}

fn overview(s: &Snapshot) -> Value {
    let mode = s
        .capabilities
        .iter()
        .find(|c| c.kind == "performance_profile");
    json!({
        "device": s.device, "motherboard": s.motherboard,
        "cpu": s.cpu, "memory": s.memory, "storage": s.storage, "gpu": s.gpu,
        "batteries": s.batteries, "ac_connected": s.ac_connected,
        "cooling": {"fans": cooling(s,"fan"), "pumps": cooling(s,"pump")},
        "mode": mode.map(|c| &c.current), "profile": s.profile,
        "alerts": s.alerts, "service": s.service,
    })
}

fn capabilities(s: &Snapshot, device: Option<&str>) -> Vec<Value> {
    // Resolve session privileges and pending changes before narrowing the
    // output. Selecting one device must not hide a competing controller.
    #[cfg(windows)]
    let can_elevate = crate::client::laptop::can_elevate(s);
    #[cfg(not(windows))]
    let can_elevate = false;
    s.capabilities
        .iter()
        .filter(|cap| device.is_none_or(|id| cap.device == id))
        .map(|cap| {
            let access = guidance::inspect(s, cap, can_elevate);
            let mut item = json!(cap);
            item["access"] = json!(match access {
                Access::Writable => "writable",
                Access::Command => "command",
                Access::ReadOnly => "read_only",
                Access::Blocked(_) => "blocked",
            });
            if let Some(reason) = access.reason() {
                item["guidance"] = json!(reason.message());
            }
            item
        })
        .collect()
}

fn diagnostic(s: &Snapshot) -> Value {
    // Do not serialize arbitrary profiles, rule names, application activity or raw logs.
    let conflicts: Vec<_> = s
        .capabilities
        .iter()
        .filter(|c| c.status == Status::Conflict)
        .map(|c| &c.id)
        .collect();
    json!({
        "owls_version": env!("CARGO_PKG_VERSION"), "service": s.service,
        "device": s.device, "motherboard": s.motherboard, "cpu": s.cpu,
        "memory": {
            "total_bytes": s.memory.total_bytes,
            "available_bytes": s.memory.available_bytes,
            "utilization_percent": s.memory.utilization_percent,
        },
        "gpu": s.gpu, "batteries": s.batteries,
        "controllers": s.controllers, "ac_connected": s.ac_connected,
        "sensors": s.sensors, "conflicts": conflicts, "alerts": s.alerts,
        "cooling": {"fans": cooling(s,"fan"), "pumps": cooling(s,"pump")},
        "configuration": {
            "profile_count": s.profiles.len(), "automation_enabled": s.automation.enabled,
            "automation_paused": s.automation.paused, "rule_count": s.automation.rules.len(),
        },
    })
}

pub fn select(cmd: &Command, mut s: Snapshot, device: Option<&str>) -> Result<Value, Failure> {
    let details = matches!(cmd, Command::Capabilities | Command::Doctor { .. })
        .then(|| capabilities(&s, device));
    if let Some(id) = device {
        s.capabilities.retain(|c| c.device == id);
        s.batteries.retain(|b| b.id == id);
        s.gpu.retain(|g| g.id == id);
        s.sensors.retain(|r| r.device == id || r.id == id);
        s.controllers.retain(|c| c == id);
        if s.capabilities.is_empty()
            && s.batteries.is_empty()
            && s.gpu.is_empty()
            && s.sensors.is_empty()
            && s.controllers.is_empty()
        {
            return Err(Failure::new(3, "Unknown device identifier"));
        }
    }
    let caps = |prefix: &str| -> Vec<&Capability> {
        s.capabilities
            .iter()
            .filter(|c| c.kind.starts_with(prefix))
            .collect()
    };
    let controls = |items: Vec<&Capability>| {
        if items.is_empty() {
            return Err(Failure::new(3, "No matching capability on this device"));
        }
        Ok(json!({"capabilities": items}))
    };
    let mut value = match cmd {
        Command::Status | Command::Probe => overview(&s),
        Command::Info => {
            json!({"device": s.device, "motherboard": s.motherboard, "cpu": s.cpu, "memory": s.memory, "gpu": s.gpu, "storage": s.storage})
        }
        Command::Devices => {
            let ids: BTreeSet<_> = s
                .capabilities
                .iter()
                .map(|c| &c.device)
                .chain(s.batteries.iter().map(|b| &b.id))
                .chain(s.gpu.iter().map(|g| &g.id))
                .chain(s.sensors.iter().map(|r| &r.device))
                .filter(|id| !id.is_empty())
                .collect();
            json!({"devices": ids, "controllers": s.controllers, "device": s.device, "motherboard": s.motherboard})
        }
        Command::Capabilities => json!({}),
        Command::Doctor { .. } => diagnostic(&s),
        Command::Monitor { group, .. } => {
            s.sensors.retain(|r| match group {
                Some(Group::Cpu) => r.device == "cpu",
                Some(Group::Memory) => r.device == "memory",
                Some(Group::Gpu) => s.gpu.iter().any(|gpu| gpu.id == r.device),
                None => true,
            });
            let mut fields = match group {
                Some(Group::Cpu) => json!({"cpu": s.cpu}),
                Some(Group::Memory) => json!({"memory": s.memory}),
                Some(Group::Gpu) => json!({"gpu": s.gpu}),
                None => json!({"cpu": s.cpu, "gpu": s.gpu, "memory": s.memory}),
            };
            fields["sensors"] = json!(s.sensors);
            fields
        }
        Command::Sensors { action: sub } => {
            if let Some(Sensors::List { kind: Some(kind) }) = sub {
                s.sensors.retain(|r| r.kind == *kind);
            }
            json!({"sensors": s.sensors})
        }
        Command::Board {
            action: Some(Board::Controllers),
        } => json!({"controllers": s.controllers}),
        Command::Board {
            action: Some(action @ (Board::Sensors | Board::Voltages)),
        } => {
            let strix = crate::core::strix(&s);
            s.sensors.retain(|r| {
                (r.device == "motherboard" || (strix && matches!(r.kind.as_str(), "fan" | "pump")))
                    && (!matches!(action, Board::Voltages) || r.kind == "voltage")
            });
            json!({"sensors": s.sensors})
        }
        Command::Board {
            action: Some(Board::Firmware),
        }
        | Command::Firmware {
            action: None | Some(Firmware::Info),
        } => {
            json!({"motherboard": s.motherboard, "capabilities": caps("firmware")})
        }
        Command::Board {
            action: Some(Board::Fans),
        } => {
            json!({"fans":cooling(&s,"fan"),"pumps":cooling(&s,"pump"),"capabilities":([caps("fan_"),caps("pump_")].concat())})
        }
        Command::Fan {
            action: None | Some(Fan::List | Fan::Status),
        } => {
            json!({"fans": cooling(&s,"fan"), "capabilities": caps("fan_")})
        }
        Command::Board { action: _ } => json!({"motherboard": s.motherboard}),
        Command::System { action } => controls(match action {
            Some(System::BootSound { .. }) => caps("boot_sound"),
            Some(System::McuPowersave { .. }) => caps("mcu_powersave"),
            Some(System::LidResume { .. }) => caps("lid_resume"),
            _ => [
                caps("boot_sound"),
                caps("mcu_powersave"),
                caps("lid_resume"),
                caps("charge_mode"),
                caps("thermal_profile"),
            ]
            .concat(),
        })?,
        Command::Mode { .. } => controls(caps("performance_profile"))?,
        Command::Cpu {
            action: Some(Cpu::Power),
        } => {
            json!({"power_watts": s.cpu.power_watts, "capabilities": caps("cpu_power")})
        }
        Command::Cpu {
            action: Some(Cpu::Limits),
        } => controls(caps("cpu_power"))?,
        Command::Cpu {
            action: Some(Cpu::Boost { .. }),
        } => controls(caps("cpu_boost"))?,
        Command::Cpu { action: _ } => json!({"cpu": s.cpu, "capabilities": caps("cpu_")}),
        Command::Gpu {
            action: Some(Gpu::Power),
        } => {
            json!({"gpu": s.gpu.iter().map(|g| json!({"id": g.id, "power_watts": g.power_watts})).collect::<Vec<_>>(), "capabilities": caps("gpu_power") })
        }
        Command::Gpu { action: _ } => json!({"gpu": s.gpu, "capabilities": caps("gpu_")}),
        Command::Fan {
            action: Some(Fan::Curve(Curve::List)),
        } => {
            let curves: BTreeSet<_> = caps("fan_curve")
                .into_iter()
                .flat_map(|c| &c.choices)
                .filter(|name| *name != "auto")
                .collect();
            json!({"curves": curves})
        }
        Command::Pump { .. } => json!({"pumps": cooling(&s,"pump"), "capabilities": caps("pump_")}),
        Command::Battery {
            action: Some(Battery::Health),
        } => {
            json!({"batteries": s.batteries.iter().map(|b| json!({
            "id": b.id, "health_percent": b.health_percent, "full_wh": b.full_wh, "design_wh": b.design_wh, "cycles": b.cycles
        })).collect::<Vec<_>>() })
        }
        Command::Battery { action: _ } => {
            json!({"batteries": s.batteries, "capabilities": ([caps("battery_"),caps("charge_mode")].concat())})
        }
        Command::Light {
            action: Some(Light::Thinklight { .. }),
        } => controls(caps("keyboard_thinklight"))?,
        Command::Light {
            action: Some(Light::Bar { .. }),
        } => controls(caps("rgb_lightbar"))?,
        Command::Light { action: _ } => {
            controls([caps("keyboard_"), caps("rgb_"), caps("argb_")].concat())?
        }
        Command::Display {
            action: Some(Display::Overdrive { .. }),
        } => controls(caps("display_panel_overdrive"))?,
        Command::Display {
            action: Some(Display::PrivacyGuard { .. }),
        } => controls(caps("display_privacy_guard"))?,
        Command::Display {
            action: Some(Display::AutoBrightness { .. }),
        } => controls(caps("display_auto_brightness"))?,
        Command::Display { action: _ } => controls(caps("display_"))?,
        Command::Input {
            action: Some(Input::Touchpad { .. }),
        } => controls(caps("touchpad"))?,
        Command::Input {
            action: Some(Input::Trackpoint(TrackPoint::Scroll { .. })),
        } => controls(caps("trackpoint_scroll"))?,
        Command::Input {
            action: Some(Input::Trackpoint(TrackPoint::PressToSelect { .. })),
        } => controls(caps("trackpoint_press_to_select"))?,
        Command::Input {
            action: Some(Input::Trackpoint(_)),
        } => controls(caps("trackpoint"))?,
        Command::Input { action: _ } => controls([caps("touchpad"), caps("trackpoint")].concat())?,
        Command::Profile { action: _ } => json!({"profile": s.profile, "profiles": s.profiles}),
        Command::Automation {
            action: Some(Automation::History),
        } => json!({"history": s.history}),
        Command::Alert {
            action: Some(Alert::History),
        } => json!({"history": s.alert_history}),
        Command::Automation {
            action: Some(Automation::List),
        } => json!({"rules": s.automation.rules}),
        Command::Automation { action: _ } => json!({"automation": s.automation}),
        Command::Alert { action: _ } => json!({"alerts": s.alerts}),
        Command::Firmware {
            action: Some(Firmware::Get { key }),
        } => controls(
            caps("firmware")
                .into_iter()
                .filter(|c| c.device == *key)
                .collect(),
        )?,
        Command::Firmware {
            action: Some(Firmware::Pending),
        } => {
            let pending: Vec<_> = caps("firmware")
                .into_iter()
                .filter(|c| {
                    c.current.get("pending").is_some_and(|v| !v.is_null())
                        || (c.kind == "firmware_pending_reboot" && c.current == true)
                })
                .collect();
            json!({"pending": pending})
        }
        Command::Firmware { action: _ } => {
            json!({"capabilities": caps("firmware"), "motherboard": s.motherboard})
        }
        Command::Service { action: _ } => json!({"service": s.service}),
        #[cfg(feature = "desktop")]
        Command::Ui => return Err(Failure::new(1, "Unexpected query")),
        Command::Daemon(_) | Command::Fan { action: _ } | Command::Completions { .. } => {
            return Err(Failure::new(1, "Unexpected query"));
        }
    };
    if matches!(cmd, Command::Gpu { .. } | Command::Status | Command::Probe) {
        graphics(&mut value, &s);
    }
    if let Some(items) = details {
        value["capabilities"] = Value::Array(items);
    }
    value["simulated"] = json!(s.simulated);
    value["timestamp"] = json!(s.timestamp);
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Sensor;

    #[test]
    fn doctor_and_capabilities_agree_without_overwriting_provider_status() {
        let s = Snapshot {
            capabilities: vec![
                Capability {
                    kind: "gpu_switch".into(),
                    device: "system".into(),
                    status: Status::PermissionDenied,
                    condition: "Hardware access denied".into(),
                    ..Default::default()
                },
                Capability {
                    kind: "battery_charge_limit".into(),
                    device: "BAT0".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let channels = select(&Command::Capabilities, s.clone(), Some("system")).unwrap();
        let report = select(&Command::Doctor { export: None }, s, Some("system")).unwrap();
        assert_eq!(channels["capabilities"], report["capabilities"]);
        assert_eq!(channels["capabilities"].as_array().unwrap().len(), 1);
        let gpu = &channels["capabilities"][0];
        assert_eq!(gpu["status"], "permission_denied");
        assert_eq!(gpu["condition"], "Hardware access denied");
        assert_eq!(gpu["access"], "blocked");
        assert_eq!(gpu["guidance"], guidance::Reason::Permission.message());
    }

    #[test]
    fn graphics_policy_and_pending_target_do_not_replace_active_mode() {
        let mut s = Snapshot::default();
        for (kind, value) in [
            ("gpu_switch", "hybrid"),
            ("gpu_policy", "auto"),
            ("gpu_pending", "discrete"),
        ] {
            s.capabilities.push(Capability {
                kind: kind.into(),
                current: json!(value),
                device: "system".into(),
                reboot: kind == "gpu_pending",
                ..Default::default()
            });
        }
        let body = select(
            &Command::Gpu {
                action: Some(Gpu::Status),
            },
            s,
            None,
        )
        .unwrap();
        assert_eq!(body["gpu_mode"], "hybrid");
        assert_eq!(body["gpu_policy"], "auto");
        assert_eq!(body["gpu_pending"], "discrete");
        assert_eq!(body["gpu_reboot_required"], true);
    }

    #[test]
    fn filtering_keeps_zero_and_unknown_distinct() {
        let mut s = Snapshot::default();
        for (id, device, kind, value) in [
            ("a", "cpu", "temperature", Some(0.0)),
            ("b", "cpu", "temperature", None),
            ("c", "cpu", "voltage", Some(1.1)),
            ("d", "gpu", "temperature", Some(40.0)),
        ] {
            s.sensors.push(Sensor {
                id: id.into(),
                device: device.into(),
                kind: kind.into(),
                value,
                ..Default::default()
            });
        }
        let cmd = Command::Sensors {
            action: Some(Sensors::List {
                kind: Some("temperature".into()),
            }),
        };
        let view = select(&cmd, s, Some("cpu")).unwrap();
        let sensors = view["sensors"].as_array().unwrap();
        assert_eq!(sensors.len(), 2);
        assert_eq!(sensors[0]["value"], 0.0);
        assert!(sensors[1]["value"].is_null());
    }

    #[test]
    fn report_omits_user_defined_names_and_logs() {
        let mut s = Snapshot::default();
        s.profiles.push("private".into());
        s.automation.rules.push("private".into());
        s.automation.active_rule = Some("private".into());
        s.history.push("private".into());
        s.memory.modules.push(crate::core::MemoryModule {
            part_number: "private".into(),
            ..Default::default()
        });
        let report = diagnostic(&s);
        assert!(!report.to_string().contains("private"));
        assert!(report["memory"].get("modules").is_none());
        assert_eq!(report["configuration"]["rule_count"], 1);
    }

    #[test]
    fn board_voltage_never_includes_battery_voltage() {
        let mut s = Snapshot::default();
        for device in ["BAT0", "motherboard"] {
            s.sensors.push(Sensor {
                device: device.into(),
                kind: "voltage".into(),
                ..Default::default()
            });
        }
        let cmd = Command::Board {
            action: Some(Board::Voltages),
        };
        let view = select(&cmd, s, None).unwrap();
        assert_eq!(view["sensors"].as_array().unwrap().len(), 1);
        assert_eq!(view["sensors"][0]["device"], "motherboard");
    }
}
