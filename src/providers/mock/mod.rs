//! Deterministic, in-memory lab. Never delegates to a native provider.
use crate::core::{
    Battery, Board, Capability, Cpu, Device, Failure, Gpu, Memory, Provider, Sensor, Snapshot,
    Status,
    cooling::{Curve, max_demand},
    now_ms,
};
use serde_json::{Value, json};
use std::collections::HashMap;

mod hardware;

pub const SCENARIOS: &[&str] = &[
    "rog",
    "rog-single",
    "rog-triple",
    "thinkpad",
    "thinkpad-dual",
    "desktop",
    "strix",
    "workstation",
    "nuvoton",
    "ite",
    "shared",
    "water",
    "no-dgpu",
    "sleeping-gpu",
    "gpu-busy",
    "external-display",
    "mux",
    "driver-missing",
    "denied",
    "sensor-fault",
    "stalled",
    "timeout",
    "partial",
    "conflict",
    "on-battery",
    "low-battery",
];

pub struct Mock {
    state: Snapshot,
    scenario: String,
    full: HashMap<String, (u8, u64)>,
    previous_temp: Option<f64>,
    curves: Vec<Curve>,
}

fn setting(device: &str, kind: &str, current: Value, choices: &[&str]) -> Capability {
    let mut cap = Capability {
        id: format!("{device}.{kind}"),
        device: device.into(),
        kind: kind.into(),
        controller: "simulator".into(),
        source: "mock".into(),
        status: Status::Available,
        readable: true,
        writable: true,
        verified: true,
        default: current.clone(),
        current,
        choices: choices.iter().map(|s| s.to_string()).collect(),
        persistence: "runtime".into(),
        restorable: true,
        ..Default::default()
    };
    let range = match kind {
        "battery_charge_limit" => Some((50, 100, "%")),
        "battery_charge_threshold" => Some((0, 100, "%")),
        "keyboard_backlight" => Some((0, 3, "level")),
        "firmware" => {
            cap.reboot = true;
            cap.restorable = false;
            cap.persistence = "pending_reboot".into();
            None
        }
        _ => None,
    };
    if let Some((min, max, unit)) = range {
        cap.min = Some(min);
        cap.max = Some(max);
        cap.step = Some(1);
        cap.unit = unit.into();
    }
    cap
}

fn sensor(device: &str, kind: &str, name: &str, unit: &str, value: Option<f64>) -> Sensor {
    Sensor {
        id: format!("{device}.{kind}"),
        device: device.into(),
        kind: kind.into(),
        name: name.into(),
        unit: unit.into(),
        value,
        source: "mock".into(),
        status: if value.is_some() { "valid" } else { "offline" }.into(),
        ..Default::default()
    }
}
fn gpu(id: &str, vendor: &str) -> Gpu {
    Gpu {
        id: id.into(),
        vendor: vendor.into(),
        model: format!("Simulated {vendor} GPU"),
        vram_bytes: (id == "dgpu").then_some(12 << 30),
        driver: "mock".into(),
        state: "active".into(),
        temperature_celsius: Some(42.),
        power_watts: Some(18.2),
        utilization_percent: Some(8.),
    }
}

/// Exercise the same preview, confirmation and restore path as the native
/// controller. Only simulated data is touched, including during readback.
fn simulate_headers(state: &mut Snapshot, curves: &[Curve]) {
    use super::strix;
    const TEMPS: [u8; 5] = [30, 50, 65, 80, 90];
    let mut extra = Vec::new();
    for header in state
        .capabilities
        .iter_mut()
        .filter(|c| crate::core::safety::strix_header(c))
    {
        let pump = header.kind == "pump_mode";
        let original = if pump {
            [140, 165, 200, 230]
        } else {
            [70, 100, 145, 205]
        };
        let mut offers = strix::offers(TEMPS, original, pump, curves);
        let active = offers
            .iter()
            .find(|(name, _)| header.current == *name)
            .map(|(_, duty)| *duty);
        if active.is_some() {
            offers = vec![("auto".into(), original)];
        }
        header.choices = offers.iter().map(|(name, _)| name.clone()).collect();
        header.condition = strix::condition(active.is_some(), pump).into();
        let duty = active.unwrap_or(original);
        let prefix = if pump { "pump" } else { "fan" };
        for (suffix, value) in [
            ("pwm", json!(duty[1])),
            ("curve_points", strix::points(TEMPS, duty, &offers)),
        ] {
            let kind = format!("{prefix}_{suffix}");
            extra.push(Capability {
                id: format!("asus.strix.{}.{kind}", header.device),
                kind,
                current: value,
                writable: false,
                status: Status::ReadOnly,
                condition: String::new(),
                choices: vec![],
                default: Value::Null,
                ..header.clone()
            });
        }
    }
    state.capabilities.extend(extra);
}

impl Mock {
    pub fn new(scenario: &str) -> Result<Self, Failure> {
        if !SCENARIOS.contains(&scenario) {
            return Err(Failure::new(2, "Unknown simulation"));
        }
        let laptop = !matches!(
            scenario,
            "desktop" | "strix" | "workstation" | "nuvoton" | "ite" | "shared" | "water"
        );
        let thinkpad = scenario.starts_with("thinkpad");
        let vendor = if thinkpad {
            "Lenovo"
        } else if scenario == "ite" {
            "Gigabyte"
        } else {
            "ASUS"
        };
        let model = if thinkpad {
            "ThinkPad"
        } else if laptop {
            "ROG"
        } else {
            "Desktop"
        };
        let kind = if laptop {
            "laptop"
        } else if scenario == "workstation" {
            "workstation"
        } else {
            "desktop"
        };
        let chip = if laptop {
            "EC"
        } else if scenario == "strix" {
            "nct6798"
        } else if scenario == "ite" {
            "it87"
        } else {
            "nct6775"
        };
        let temp = (scenario != "sensor-fault").then_some(46.5);
        let mut state = Snapshot {
            simulated: true,
            device: Device {
                kind: kind.into(),
                vendor: vendor.into(),
                model: format!("{model} • {scenario} (simulated)"),
                os: "mock".into(),
                kernel: "mock".into(),
            },
            motherboard: Board {
                vendor: vendor.into(),
                model: format!("{model} simulation board"),
                revision: "SIM".into(),
                bios: "SIM-1".into(),
            },
            cpu: Cpu {
                model: "Simulated 8-core CPU".into(),
                cores: Some(8),
                threads: Some(16),
                temperature_celsius: temp,
                power_watts: Some(32.4),
                utilization_percent: Some(12.5),
                frequency_mhz: Some(3200.),
            },
            storage: hardware::storage(),
            memory: Memory {
                modules: hardware::modules(laptop),
                total_bytes: Some(32 << 30),
                available_bytes: Some(20 << 30),
                utilization_percent: Some(37.5),
            },
            ac_connected: Some(!matches!(scenario, "on-battery" | "low-battery")),
            controllers: vec![chip.into(), "RGB (simulated)".into()],
            sensors: vec![
                sensor("cpu", "temperature", "CPU Package", "°C", temp),
                sensor("cpu", "power", "CPU Package", "W", Some(32.4)),
                sensor("cpu", "utilization", "CPU", "%", Some(12.5)),
                sensor("memory", "utilization", "Memory", "%", Some(37.5)),
                sensor("motherboard", "temperature", "Mainboard", "°C", Some(36.5)),
                sensor("motherboard", "voltage", "Vcore", "V", Some(1.08)),
            ],
            capabilities: vec![
                setting(
                    "system",
                    "performance_profile",
                    json!("balanced"),
                    &["quiet", "balanced", "performance", "turbo", "custom"],
                ),
                setting("cpu", "cpu_boost", json!(true), &[]),
                setting(
                    "wake-on-lan",
                    "firmware",
                    json!({"current":"disabled","pending":null}),
                    &["disabled", "enabled"],
                ),
            ],
            ..Default::default()
        };
        let light = if laptop { "keyboard" } else { "motherboard" };
        state.capabilities.extend([
            setting(light, "keyboard_backlight", json!(2), &[]),
            setting(
                light,
                "rgb_effect",
                json!("static"),
                &["static", "breathing", "wave", "rainbow", "off"],
            ),
            setting(light, "rgb_color", json!("#66C8BA"), &[]),
        ]);
        if laptop {
            state.gpu.push(gpu("igpu", "Intel"));
            let mut brightness = setting("internal", "display_brightness", json!(70), &[]);
            brightness.unit = "%".into();
            brightness.choices = (1..=100).map(|v| v.to_string()).collect();
            state.capabilities.push(brightness);
            if !thinkpad {
                for kind in ["boot_sound", "mcu_powersave", "lid_resume"] {
                    state
                        .capabilities
                        .push(setting("system", kind, json!(false), &[]));
                }
                state.capabilities.extend([
                    setting("internal", "display_panel_overdrive", json!(false), &[]),
                    setting("internal", "display_auto_brightness", json!(false), &[]),
                    setting("internal", "display_mini_led", json!(0), &["0", "1", "2"]),
                    setting("lightbar", "rgb_lightbar", json!(true), &[]),
                ]);
            }
            state.capabilities.push(setting(
                "internal",
                "display_refresh_rate",
                json!(120),
                &["60", "120", "165"],
            ));
            state
                .capabilities
                .push(setting("touchpad", "touchpad", json!(true), &[]));
            if thinkpad {
                for (key, default) in [
                    ("KeyboardBeep", "Enable"),
                    ("CPUPowerManagement", "Automatic"),
                    ("StartupOptionKeys", "Enable"),
                ] {
                    state.capabilities.push(setting(
                        key,
                        "firmware",
                        json!({"current":default,"pending":null}),
                        &[default, "Disable"],
                    ));
                }
                state.capabilities.push(setting(
                    "internal",
                    "display_privacy_guard",
                    json!(false),
                    &[],
                ));
                state
                    .capabilities
                    .push(setting("trackpoint", "trackpoint", json!(true), &[]));
            }
            for i in 0..if scenario == "thinkpad-dual" { 2 } else { 1 } {
                let id = format!("BAT{i}");
                let percent = if scenario == "low-battery" {
                    15.
                } else {
                    72. - i as f64 * 10.
                };
                state.batteries.push(Battery {
                    id: id.clone(),
                    model: format!("Simulated pack {i}"),
                    percent: Some(percent),
                    health_percent: Some(90.),
                    power_watts: Some(12.),
                    full_wh: Some(54.),
                    design_wh: Some(60.),
                    remaining_wh: Some(0.54 * percent),
                    cycles: Some(100),
                    status: if state.ac_connected == Some(true) {
                        "Charging"
                    } else {
                        "Discharging"
                    }
                    .into(),
                    start: Some(40),
                    end: Some(80),
                });
                state
                    .sensors
                    .push(sensor(&id, "capacity", &id, "%", Some(percent)));
                state.capabilities.extend([
                    setting(&id, "battery_charge_limit", json!(80), &[]),
                    setting(&id, "battery_charge_threshold", json!([40, 80]), &[]),
                    setting(&id, "battery_full", json!(false), &[]),
                ]);
                if thinkpad {
                    state
                        .capabilities
                        .push(setting(&id, "battery_pause", json!(false), &[]));
                }
            }
        }
        if scenario != "no-dgpu" {
            let mut discrete = gpu("dgpu", "NVIDIA");
            if scenario == "sleeping-gpu" {
                discrete.state = "suspended".into();
                discrete.utilization_percent = None;
                discrete.temperature_celsius = None;
                discrete.power_watts = None;
            }
            state.gpu.push(discrete);
            if laptop {
                state.capabilities.push(setting(
                    "system",
                    "gpu_switch",
                    json!("hybrid"),
                    &["hybrid", "eco", "auto", "discrete"],
                ));
            }
        }
        if scenario == "workstation" {
            state.gpu.push(gpu("dgpu-secondary", "AMD"))
        }
        let fans: &[&str] = match scenario {
            "shared" => &["cpu-fan", "chassis-group"],
            "strix" => &["cpu-fan", "chassis-fan-1"],
            "rog-triple" => &["cpu-fan", "gpu-fan", "aux-fan"],
            "rog-single" | "thinkpad" | "thinkpad-dual" | "no-dgpu" => &["cpu-fan"],
            _ if laptop => &["cpu-fan", "gpu-fan"],
            _ => &["cpu-fan", "chassis-fan-1", "chassis-fan-2"],
        };
        for id in fans {
            let speed = if scenario == "stalled" { 0. } else { 850. };
            state
                .sensors
                .push(sensor(id, "fan", id, "RPM", Some(speed)));
            let mut c = setting(
                id,
                "fan_curve",
                json!("auto"),
                &["auto", "silent", "airflow"],
            );
            c.controller = chip.into();
            c.condition = if *id == "chassis-group" {
                "Shared PWM, single tachometer"
            } else {
                "Firmware curve (simulated)"
            }
            .into();
            if speed == 0. || temp.is_none() {
                c.status = Status::Blocked;
                c.writable = false;
            }
            state.capabilities.push(c);
        }
        if scenario == "strix" {
            state.motherboard.model = "ROG STRIX B550-I GAMING".into();
            state.controllers.push("ASUS ROG STRIX".into());
            state
                .capabilities
                .retain(|c| c.kind != "keyboard_backlight");
            for cap in &mut state.capabilities {
                if cap.kind == "rgb_effect" {
                    cap.choices.retain(|c| c != "wave");
                }
            }
            state.sensors.push(sensor(
                "motherboard",
                "current",
                "CPU current",
                "A",
                Some(20.5),
            ));
            state
                .capabilities
                .push(setting("aio-pump", "pump_mode", json!("auto"), &["boost"]));
            for cap in state
                .capabilities
                .iter_mut()
                .filter(|c| matches!(c.kind.as_str(), "fan_curve" | "pump_mode"))
            {
                cap.id = format!("asus.strix.{}.{}", cap.device, cap.kind);
                cap.source = "nct6775".into();
                cap.controller = "NCT6798".into();
                cap.restorable = false;
            }
        }
        if matches!(scenario, "water" | "strix") {
            state
                .sensors
                .push(sensor("aio-pump", "pump", "AIO Pump", "RPM", Some(2200.)));
            if scenario == "water" {
                state.capabilities.push(Capability {
                    id: "aio-pump.monitor".into(),
                    device: "aio-pump".into(),
                    kind: "pump_monitoring".into(),
                    readable: true,
                    status: Status::ReadOnly,
                    current: json!(2200),
                    unit: "RPM".into(),
                    source: "mock".into(),
                    ..Default::default()
                });
            }
        }
        match scenario {
            "external-display" | "gpu-busy" => {
                if let Some(c) = state
                    .capabilities
                    .iter_mut()
                    .find(|c| c.kind == "gpu_switch")
                {
                    c.writable = false;
                    c.status = Status::Conflict;
                    c.condition = if scenario == "gpu-busy" {
                        "GPU in use"
                    } else {
                        "External display depends on GPU"
                    }
                    .into();
                }
            }
            "stalled" => state
                .alerts
                .push("Fan stopped. Automatic control retained.".into()),
            "sensor-fault" => state
                .alerts
                .push("CPU sensor offline. Automatic control retained.".into()),
            "conflict" | "denied" | "driver-missing" => {
                for cap in &mut state.capabilities {
                    cap.writable = false;
                    cap.status = match scenario {
                        "denied" => Status::PermissionDenied,
                        "conflict" => Status::Conflict,
                        _ => Status::DriverMissing,
                    };
                }
            }
            _ => (),
        }
        Ok(Self {
            state,
            scenario: scenario.into(),
            full: HashMap::new(),
            previous_temp: None,
            curves: Vec::new(),
        })
    }

    fn sync_batteries(&mut self, now: u64) {
        for b in &mut self.state.batteries {
            if let Some(&(saved, expires)) = self.full.get(&b.id)
                && (b.percent.is_some_and(|p| p >= 100.) || expires <= now)
            {
                if b.end == Some(100) {
                    b.end = Some(saved)
                } else {
                    self.state
                        .alerts
                        .push(format!("{} charge settings changed externally", b.id))
                }
                self.full.remove(&b.id);
            }
            for c in self
                .state
                .capabilities
                .iter_mut()
                .filter(|c| c.device == b.id)
            {
                match c.kind.as_str() {
                    "battery_charge_limit" => c.current = json!(b.end),
                    "battery_charge_threshold" => c.current = json!([b.start, b.end]),
                    "battery_full" => c.current = json!(self.full.contains_key(&b.id)),
                    _ => (),
                }
            }
        }
    }
}

impl Provider for Mock {
    fn set_cooling(&mut self, settings: std::sync::Arc<crate::core::policy::Cooling>) {
        for cap in &mut self.state.capabilities {
            if cap.kind == "fan_curve" && cap.writable {
                cap.choices
                    .retain(|name| !self.curves.iter().any(|curve| &curve.name == name));
                cap.choices
                    .extend(settings.curves.iter().map(|curve| curve.name.clone()));
            }
        }
        self.curves.clone_from(&settings.curves);
    }

    fn gpu_processes(&mut self) -> Result<Value, Failure> {
        Ok(if self.scenario == "gpu-busy" {
            json!([{"device": "dgpu", "pid": 1248, "name": "mock-game", "integrated": false}])
        } else {
            json!([])
        })
    }
    fn probe(&mut self) -> Result<Snapshot, Failure> {
        let now = now_ms();
        self.sync_batteries(now);
        let mut s = self.state.clone();
        s.timestamp = now;
        for c in &mut s.capabilities {
            c.updated_at = now
        }
        // Vary only simulated telemetry, never the user's control settings.
        let t = (now % 120_000) as f64 * std::f64::consts::TAU / 120_000.;
        let load = (0.65 * (3. * t).sin() + 0.35 * (11. * t).sin()) * 0.5 + 0.5;
        let sample = |v: f64| (v * 10.).round() / 10.;
        s.cpu.utilization_percent = Some(sample(7. + 34. * load));
        s.cpu.power_watts = Some(sample(17. + 25. * load));
        s.cpu.temperature_celsius = s.cpu.temperature_celsius.map(|_| sample(41. + 11. * load));
        for g in &mut s.gpu {
            if g.state == "active" {
                g.temperature_celsius = Some(sample(42. + 2. * (4. * t).cos()));
                s.sensors.push(sensor(
                    &g.id,
                    "temperature",
                    &g.model,
                    "°C",
                    g.temperature_celsius,
                ));
                s.sensors
                    .push(sensor(&g.id, "power", &g.model, "W", g.power_watts));
                s.sensors.push(sensor(
                    &g.id,
                    "utilization",
                    &g.model,
                    "%",
                    g.utilization_percent,
                ));
            }
        }
        let hottest_gpu = s
            .gpu
            .iter()
            .filter(|gpu| gpu.state == "active")
            .filter_map(|gpu| gpu.temperature_celsius)
            .reduce(f64::max);
        for r in &mut s.sensors {
            r.timestamp = now;
            if r.device == "cpu" {
                r.value = match r.kind.as_str() {
                    "temperature" => s.cpu.temperature_celsius,
                    "power" => s.cpu.power_watts,
                    "utilization" => s.cpu.utilization_percent,
                    _ => r.value,
                };
            }
            if r.kind == "fan"
                && let Some(c) = s
                    .capabilities
                    .iter()
                    .find(|c| c.device == r.device && c.kind == "fan_curve")
                && let Some(curve) = c.current.as_str().and_then(|name| {
                    Curve::preset(name)
                        .or_else(|| self.curves.iter().find(|c| c.name == name).cloned())
                })
                && let Some(demand) = max_demand(
                    &[
                        (&curve, s.cpu.temperature_celsius, self.previous_temp),
                        (&curve, hottest_gpu, None),
                    ],
                    25.,
                )
            {
                // Synthetic tachometer model, specific to this simulated fan.
                r.value = Some((400. + 1800. * (demand / 100.).sqrt()).round());
            }
        }
        if self.scenario == "strix" {
            simulate_headers(&mut s, &self.curves);
        }
        self.previous_temp = s.cpu.temperature_celsius;
        Ok(s)
    }
    fn write(&mut self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        if self.scenario == "timeout" {
            return Err(Failure::new(9, "Simulated device timeout"));
        }
        if self.scenario == "partial" && cap.kind == "fan_curve" {
            return Err(Failure::new(8, "Simulated fan controller failure"));
        }
        let c = self
            .state
            .capabilities
            .iter_mut()
            .find(|c| c.id == cap.id && c.current == cap.current && c.writable)
            .ok_or_else(|| Failure::new(6, "Stale capability"))?;
        match c.kind.as_str() {
            "battery_charge_threshold" | "battery_charge_limit" | "battery_full" => {
                let b = self
                    .state
                    .batteries
                    .iter_mut()
                    .find(|b| b.id == c.device)
                    .ok_or_else(|| Failure::new(6, "Battery removed"))?;
                match c.kind.as_str() {
                    "battery_charge_threshold" => {
                        b.start = serde_json::from_value(value[0].clone()).ok();
                        b.end = serde_json::from_value(value[1].clone()).ok();
                    }
                    "battery_charge_limit" => b.end = serde_json::from_value(value.clone()).ok(),
                    _ if *value == true => {
                        let saved = b.end.ok_or_else(|| Failure::new(12, "Unknown limit"))?;
                        self.full
                            .insert(c.device.clone(), (saved, now_ms() + 14_400_000));
                        b.end = Some(100);
                    }
                    _ => {
                        if b.end != Some(100) {
                            return Err(Failure::new(6, "Limit changed externally"));
                        }
                        if let Some((original, _)) = self.full.remove(&c.device) {
                            b.end = Some(original)
                        }
                    }
                }
            }
            "gpu_switch" => {
                for g in &mut self.state.gpu {
                    let off = (*value == "eco" && g.id == "dgpu")
                        || (*value == "discrete" && g.id == "igpu");
                    if off {
                        g.state = "disabled".into();
                        g.temperature_celsius = None;
                        g.power_watts = None;
                        g.utilization_percent = None;
                    } else {
                        *g = gpu(&g.id, &g.vendor)
                    }
                }
            }
            "firmware" => {
                c.current["pending"] = value.clone();
                return Ok(());
            }
            _ => (),
        }
        c.current = value.clone();
        if self.scenario == "strix"
            && c.kind == "rgb_color"
            && let Some(effect) = self
                .state
                .capabilities
                .iter_mut()
                .find(|c| c.kind == "rgb_effect")
        {
            effect.current = json!("static");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Change, safety::prepare};
    #[test]
    fn all_scenarios_are_isolated() {
        for name in SCENARIOS {
            let mut m = Mock::new(name).unwrap();
            let state = m.probe().unwrap();
            assert!(state.simulated);
            let ids: std::collections::HashSet<_> =
                state.capabilities.iter().map(|c| &c.id).collect();
            assert_eq!(ids.len(), state.capabilities.len());
        }
    }
    #[test]
    fn restore_only_unchanged_batteries() {
        let mut m = Mock::new("thinkpad-dual").unwrap();
        let full = Change {
            kind: "battery_full".into(),
            device: None,
            value: json!(true),
        };
        assert_eq!(prepare(&m.probe().unwrap(), &full).unwrap_err().code, 2);
        for id in ["BAT0", "BAT1"] {
            let op = prepare(
                &m.probe().unwrap(),
                &Change {
                    device: Some(id.into()),
                    ..full.clone()
                },
            )
            .unwrap();
            m.write(&op.capability, &op.desired()).unwrap();
        }
        m.state.batteries[1].end = Some(90);
        m.sync_batteries(u64::MAX);
        assert_eq!(m.state.batteries[0].end, Some(80));
        assert_eq!(m.state.batteries[1].end, Some(90));
        assert!(!m.state.alerts.is_empty());
    }
}
