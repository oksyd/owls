//! Convert native, documented kernel interfaces to the Owls model.
//! No vendor-specific register access or graphics runtime initialization.
use crate::core::{Board, Capability, Cpu, Device, Sensor, Snapshot, Status, now_ms};
use crate::hal::Identity;
use serde_json::Value;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::Generic;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{Generic, matches_laptop, supported_laptop};

#[cfg(any(windows, all(test, feature = "desktop")))]
pub(crate) fn unavailable_panel() -> Capability {
    Capability {
        id: "windows.internal.brightness".into(),
        kind: "display_brightness".into(),
        device: "internal".into(),
        controller: "Windows".into(),
        source: "WmiMonitorBrightness".into(),
        unit: "%".into(),
        status: Status::Unavailable,
        ..Default::default()
    }
}

/// Only identifies candidates for SCI probing. Validate the board, driver
/// and actual firmware endpoints separately before offering any controls.
pub(crate) fn is_rog_notebook(state: &Snapshot) -> bool {
    let device = &state.device;
    let board = state.motherboard.model.to_ascii_uppercase();
    let model = device.model.to_ascii_uppercase();
    let known = crate::hal::rog_product_code(&model, &board);
    matches!(device.vendor.to_ascii_uppercase().as_str(), "ASUS" | "ASUSTEK COMPUTER INC." | "ASUSTEK COMPUTER INC")
        && (device.kind == "laptop" || (device.kind == "generic" && known))
        // Ally handhelds can report a laptop chassis but use a separate MCU.
        && !model.contains("ALLY")
        && !board.starts_with("RC71L")
        && !board.starts_with("RC72L")
        && (known || model.split(|c: char| !c.is_ascii_alphanumeric()).any(|s| s == "ROG"))
}

#[cfg(target_os = "linux")]
impl Generic {
    pub(crate) fn with_cooling(
        mut self,
        path: Option<&std::path::Path>,
        config: Option<&crate::core::policy::Config>,
    ) -> Self {
        if let Some(config) = config {
            self.cooling_config = crate::providers::strix::Settings {
                path: path.map(ToOwned::to_owned),
                pump: config.strix_pump.clone(),
                curves: config.curves.clone(),
            };
        }
        self
    }
}

fn device_type(identity: &Identity) -> &'static str {
    let model = identity
        .model
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if model.contains("thinkstation")
        || (model.contains("workstation") && !model.starts_with("thinkpad "))
    {
        return "workstation";
    }
    if model.contains("mini pc") || model.starts_with("nuc") || model.contains(" tiny") {
        return "mini_pc";
    }
    match identity.chassis {
        Some(8..=10 | 14 | 30..=32) => "laptop",
        Some(3..=7 | 13 | 15 | 16 | 24) => "desktop",
        Some(35 | 36) => "mini_pc",
        _ if model.starts_with("thinkpad")
            || model.contains("zephyrus")
            || model.replace('_', " ").starts_with("rog flow ")
            || crate::hal::rog_product_code(
                &model,
                identity.board_model.as_deref().unwrap_or_default(),
            ) =>
        {
            "laptop"
        }
        _ if model.starts_with("thinkcentre") => "desktop",
        _ => "generic",
    }
}

fn base(identity: Identity, memory: Option<crate::hal::Memory>) -> Snapshot {
    let mut state = Snapshot {
        timestamp: now_ms(),
        device: Device {
            kind: device_type(&identity).into(),
            vendor: identity.vendor.unwrap_or_default(),
            model: identity.model.unwrap_or_default(),
            os: std::env::consts::OS.into(),
            kernel: identity.kernel.unwrap_or_default(),
        },
        motherboard: Board {
            vendor: identity.board_vendor.unwrap_or_default(),
            model: identity.board_model.unwrap_or_default(),
            revision: identity.board_revision.unwrap_or_default(),
            bios: identity.bios.unwrap_or_default(),
        },
        cpu: Cpu {
            model: identity.cpu.unwrap_or_default(),
            cores: identity.cores.and_then(|n| n.try_into().ok()),
            threads: identity.threads.and_then(|n| n.try_into().ok()),
            ..Default::default()
        },
        ..Default::default()
    };
    if crate::core::strix(&state) {
        if state.device.kind == "generic" {
            state.device.kind = "desktop".into();
        }
        state.controllers.push("ASUS ROG STRIX".into());
    }
    state.memory.modules = identity.modules;
    if let Some(m) = memory.filter(|m| m.total_bytes > 0 && m.available_bytes <= m.total_bytes) {
        state.memory.total_bytes = Some(m.total_bytes);
        state.memory.available_bytes = Some(m.available_bytes);
        state.memory.utilization_percent =
            Some((m.total_bytes - m.available_bytes) as f64 * 100.0 / m.total_bytes as f64);
    }
    state
}

fn reading(
    id: &str,
    device: &str,
    name: &str,
    kind: &str,
    unit: &str,
    source: &str,
    value: Option<f64>,
) -> Sensor {
    Sensor {
        id: id.into(),
        device: device.into(),
        name: name.into(),
        kind: kind.into(),
        unit: unit.into(),
        source: source.into(),
        value,
        status: if value.is_some() {
            "valid"
        } else {
            "unavailable"
        }
        .into(),
        ..Default::default()
    }
}

fn monitor(state: &mut Snapshot, source: &str) {
    state.sensors.push(reading(
        "cpu.utilization",
        "cpu",
        "CPU",
        "utilization",
        "%",
        source,
        state.cpu.utilization_percent,
    ));
    state.sensors.push(reading(
        "memory.utilization",
        "memory",
        "Memory",
        "utilization",
        "%",
        source,
        state.memory.utilization_percent,
    ));
    for battery in &state.batteries {
        state.sensors.push(reading(
            &format!("{}.capacity", battery.id),
            &battery.id,
            &battery.id,
            "capacity",
            "%",
            source,
            battery.percent,
        ));
    }
    for sensor in &mut state.sensors {
        if sensor.timestamp == 0 {
            sensor.timestamp = state.timestamp;
        }
        let status = match sensor.status.as_str() {
            "permission_denied" => Status::PermissionDenied,
            "valid" | "cached" => Status::ReadOnly,
            _ => Status::Unavailable,
        };
        let kind = match sensor.kind.as_str() {
            "fan" => "fan_monitoring",
            "pump" => "pump_monitoring",
            "current" => "current_monitoring",
            "duty" => "fan_duty_monitoring",
            "temperature" => "temperature_monitoring",
            "power" => "power_monitoring",
            "voltage" => "voltage_monitoring",
            "health" => "battery_health",
            _ => "hardware_monitoring",
        };
        state.capabilities.push(Capability {
            id: format!("monitor.{}", sensor.id),
            device: sensor.device.clone(),
            kind: kind.into(),
            controller: sensor.source.clone(),
            source: sensor.source.clone(),
            readable: status == Status::ReadOnly,
            verified: status == Status::ReadOnly,
            current: sensor.value.map(Value::from).unwrap_or_default(),
            status,
            unit: sensor.unit.clone(),
            updated_at: sensor.timestamp,
            ..Default::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_inventory_is_independent_of_dynamic_usage() {
        let identity = Identity {
            modules: vec![crate::core::MemoryModule {
                slot: "DIMM_A2".into(),
                size_bytes: Some(16 << 30),
                configured_mts: Some(5600),
                ..Default::default()
            }],
            ..Default::default()
        };
        let missing = base(identity.clone(), None);
        assert_eq!(missing.memory.modules, identity.modules);
        assert!(missing.memory.total_bytes.is_none());
        let live = base(
            identity.clone(),
            Some(crate::hal::Memory {
                total_bytes: 15 << 30,
                available_bytes: 5 << 30,
            }),
        );
        assert_eq!(live.memory.modules, identity.modules);
        assert_eq!(live.memory.total_bytes, Some(15 << 30));
    }

    #[test]
    fn rog_candidates_include_flow_and_zephyrus_but_exclude_desktops_and_handhelds() {
        let mut s = Snapshot::default();
        s.device.kind = "laptop".into();
        s.device.vendor = "ASUSTeK COMPUTER INC.".into();
        for code in [
            "GV301QH", "GV302XV", "GV601", "GZ301", "GA402", "GU603HM", "GU604VI",
        ] {
            s.motherboard.model = code.into();
            for name in [
                format!("ROG_Zephyrus_M16_{code}"),
                code.to_owned(),
                format!("{code}_{code}"),
            ] {
                s.device.model = name;
                assert!(is_rog_notebook(&s));
            }
        }
        s.device.model = "ROG Flow X13 GV302XV_GV302XV".into();
        assert!(is_rog_notebook(&s));
        s.device.model = "GV302XV".into();
        assert!(!is_rog_notebook(&s));
        for name in ["GU603HM", "FROG_GU604VI", "TUF Gaming", "ROG Ally X"] {
            s.device.model = name.into();
            assert!(!is_rog_notebook(&s));
        }
        s.device.model = "ROG Zephyrus M16".into();
        s.device.kind = "desktop".into();
        assert!(!is_rog_notebook(&s));
    }

    #[test]
    fn classifies_chassis_and_product_without_guessing_from_battery() {
        for (chassis, product, kind) in [
            (10, "Unknown", "laptop"),
            (7, "Unknown", "desktop"),
            (35, "Unknown", "mini_pc"),
            (7, "ThinkStation P5", "workstation"),
            (1, "ThinkPad X1", "laptop"),
            (10, "ThinkPad P16 Mobile Workstation", "laptop"),
            (1, "Unknown", "generic"),
        ] {
            let id = Identity {
                chassis: Some(chassis),
                model: Some(product.to_owned()),
                ..Default::default()
            };
            assert_eq!(device_type(&id), kind);
        }
    }
}
