use super::{
    base, monitor, monitor_devices, reading,
    source::{self, Source},
};
use crate::core::{Battery, Capability, Failure, Gpu, Provider, Snapshot, Status, StorageDevice};
use crate::hal::{
    CpuTime,
    linux::{
        Channel, Control, Device, Input, Linux, Monitor, Supply, brightness::Panel, strix::Legacy,
    },
};
use crate::providers::{asus, battery as charging, lenovo};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::ErrorKind,
    sync::Arc,
    time::{Duration, Instant},
};

pub struct Generic {
    kernel: Arc<Linux>,
    allow_writes: bool,
    previous: BTreeMap<String, CpuTime>,
    storage: Option<(Instant, Vec<StorageDevice>)>,
    distribution: Option<String>,
    gpu_names: BTreeMap<(String, String), String>,
    platform: Source<Platform>,
    panel: Source<Option<(Capability, Panel)>>,
    cooling_config: Arc<crate::core::policy::Cooling>,
    legacy: Arc<Legacy>,
}

// hwmon, platform profiles, charging and vendor controls may all reach the
// same embedded controller. Keep them together and isolate the backlight.
#[derive(Default)]
struct Platform {
    controls: Vec<Control>,
    lenovo: Vec<lenovo::Control>,
    charging: Vec<charging::Control>,
    asus: Vec<asus::Control>,
    cooling: Vec<super::super::strix::Control>,
}

impl Generic {
    #[cfg(test)]
    pub(crate) fn from_kernel(kernel: Linux, allow_writes: bool) -> Self {
        Self {
            kernel: Arc::new(kernel),
            legacy: Default::default(),
            ..Self::new(allow_writes)
        }
    }

    pub fn new(allow_writes: bool) -> Self {
        Self {
            kernel: Default::default(),
            allow_writes,
            previous: BTreeMap::new(),
            storage: None,
            distribution: None,
            gpu_names: BTreeMap::new(),
            platform: Default::default(),
            panel: Default::default(),
            cooling_config: Default::default(),
            legacy: Arc::new(Legacy::configured()),
        }
    }

    fn process_cpu(&mut self, state: &mut Snapshot) {
        state.cpu.frequency_mhz = self.kernel.frequency_mhz();
        let samples = self.kernel.cpu_times();
        for (name, time) in &samples {
            let load = time.utilization(self.previous.get(name).copied());
            if name == "cpu" {
                state.cpu.utilization_percent = load;
            } else {
                state.sensors.push(reading(
                    &format!("{name}.utilization"),
                    "cpu",
                    name,
                    "utilization",
                    "%",
                    "procfs",
                    load,
                ));
            }
        }
        self.previous = samples;
    }

    fn process_graphics(&mut self, state: &mut Snapshot) {
        for card in self.kernel.graphics() {
            let model = card.model.unwrap_or_default();
            let vendor = card.vendor.unwrap_or_default();
            let model = self
                .gpu_names
                .entry((vendor.clone(), model))
                .or_insert_with_key(|(vendor, id)| {
                    self.kernel
                        .gpu_name(vendor, id)
                        .unwrap_or_else(|| id.clone())
                });
            let gpu = Gpu {
                id: card.id,
                vendor: match vendor.as_str() {
                    "0x8086" => "Intel",
                    "0x10de" => "NVIDIA",
                    "0x1002" => "AMD",
                    id => id,
                }
                .into(),
                driver: card.driver.unwrap_or_default(),
                model: model.clone(),
                vram_bytes: card.vram_bytes,
                state: match card.runtime.as_deref() {
                    Some("suspended") => "suspended",
                    Some("active") => "active",
                    _ => "unknown",
                }
                .into(),
                ..Default::default()
            };
            state.capabilities.push(Capability {
                id: format!("{}.state", gpu.id),
                kind: "gpu_monitoring".into(),
                device: gpu.id.clone(),
                source: "drm".into(),
                controller: gpu.driver.clone(),
                current: json!(gpu.state),
                readable: true,
                status: Status::ReadOnly,
                verified: gpu.state != "unknown",
                updated_at: state.timestamp,
                ..Default::default()
            });
            state.gpu.push(gpu);
        }
    }
}

impl Provider for Generic {
    fn set_cooling(&mut self, settings: Arc<crate::core::policy::Cooling>) {
        self.cooling_config = settings;
    }

    fn probe(&mut self) -> Result<Snapshot, Failure> {
        let mut state = base(self.kernel.identity(), self.kernel.memory());
        self.process_cpu(&mut state);
        self.process_graphics(&mut state);
        let allow = self.allow_writes;
        let kernel = self.kernel.clone();
        let legacy = self.legacy.clone();
        let cooling = self.cooling_config.clone();
        let deadline = source::deadline();
        let mut input = source::context(&state);
        input.gpu.clone_from(&state.gpu);
        let platform = self.platform.begin(input, move |platform, state| {
            platform.publish(&kernel, state, allow, &legacy, &cooling);
        });
        let panel = (state.device.kind == "laptop").then(|| {
            let kernel = self.kernel.clone();
            self.panel
                .begin(source::context(&state), move |live, state| {
                    publish_panel(live, &kernel, state, allow);
                })
        });
        // CPU and memory readings from procfs remain independently valid.
        monitor(&mut state, "linux");
        if self
            .storage
            .as_ref()
            .is_none_or(|(last, _)| last.elapsed() >= Duration::from_secs(300))
        {
            self.storage = Some((Instant::now(), self.kernel.storage()));
            self.distribution = self.kernel.distribution();
        }
        if let Some((_, disks)) = &self.storage {
            state.storage.clone_from(disks);
        }
        if let Some(os) = &self.distribution {
            state.device.os.clone_from(os);
        }
        platform.finish(&mut state, deadline);
        if let Some(panel) = panel {
            panel.finish(&mut state, deadline);
        }
        Ok(state)
    }

    fn battery_identity(&mut self, cap: &Capability) -> Result<String, Failure> {
        let kernel = self.kernel.clone();
        self.platform.control(cap, move |platform, cap| {
            platform
                .charging
                .iter()
                .find(|control| control.capability == *cap)
                .ok_or_else(|| Failure::new(6, "Battery channel changed"))?
                .identity(&kernel)
        })
    }

    fn begin_full(&mut self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        let valid = match (cap.controller.as_str(), cap.kind.as_str()) {
            ("thinkpad_acpi", "battery_charge_threshold") => *value == json!([99, 100]),
            ("asus-wmi", "battery_charge_limit") => *value == 100,
            _ => false,
        };
        if !valid {
            return Err(Failure::new(2, "Invalid temporary charge target"));
        }
        self.change(cap, value, true)
    }

    fn check_gpu(&mut self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        if !self.allow_writes {
            return Err(Failure::new(4, "Hardware writes disabled"));
        }
        let kernel = self.kernel.clone();
        let value = value.clone();
        self.platform.control(cap, move |platform, cap| {
            platform.graphics(&kernel, cap, Some(&value))
        })
    }

    fn verify_gpu_route(&mut self, cap: &Capability) -> Result<(), Failure> {
        let kernel = self.kernel.clone();
        self.platform.control(cap, move |platform, cap| {
            platform.graphics(&kernel, cap, None)
        })
    }

    fn gpu_processes(&mut self) -> Result<Value, Failure> {
        let clients = crate::hal::linux::graphics::clients(&self.kernel)
            .map_err(|_| Failure::new(6, "Cannot verify GPU devices or inspect all GPU users"))?;
        Ok(Value::Array(
            clients
                .into_iter()
                .map(|client| {
                    json!({
                        "pid": client.pid, "name": client.name, "device":client.device
                    })
                })
                .collect(),
        ))
    }

    fn write(&mut self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        self.change(cap, value, false)
    }
}

impl Generic {
    fn change(&mut self, cap: &Capability, value: &Value, full: bool) -> Result<(), Failure> {
        if !self.allow_writes {
            return Err(Failure::new(4, "Hardware writes disabled"));
        }
        if (!cap.readable && !crate::core::safety::asus_command(cap))
            || cap.status != Status::Available
            || !cap.verified
            || !cap.writable
        {
            return Err(Failure::new(4, "Control is not writable"));
        }
        let kernel = self.kernel.clone();
        if cap.kind == "display_brightness" {
            let target = value
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| Failure::new(2, "Invalid brightness"))?;
            return self.panel.control(cap, move |live, cap| {
                let (_, panel) = live
                    .take()
                    .filter(|(c, _)| c == cap)
                    .ok_or_else(|| Failure::new(6, "Panel configuration changed"))?;
                panel.set(&kernel, target).map_err(|e| match e.kind() {
                    ErrorKind::WouldBlock => {
                        Failure::new(6, "Monitor or brightness changed. Preview again")
                    }
                    ErrorKind::PermissionDenied => Failure::new(4, "Backlight access denied"),
                    ErrorKind::InvalidInput => Failure::new(2, "Unsupported brightness"),
                    ErrorKind::InvalidData => Failure::new(12, "Cannot verify the new brightness"),
                    _ => Failure::new(8, "Backlight driver rejected the setting"),
                })
            });
        }
        let value = value.clone();
        self.platform.control(cap, move |platform, cap| {
            if full && kernel.power().0 != Some(true) {
                return Err(Failure::new(
                    6,
                    "Connect AC power before starting temporary charging",
                ));
            }
            platform.write(&kernel, cap, &value)
        })
    }
}

fn publish_panel(
    live: &mut Option<(Capability, Panel)>,
    kernel: &Linux,
    state: &mut Snapshot,
    allow: bool,
) {
    *live = None;
    if let Some(panel) = Panel::probe(kernel) {
        let writable = allow && panel.writable;
        let cap = Capability {
            id: format!("{}.display_brightness", panel.name),
            kind: "display_brightness".into(),
            device: "internal".into(),
            source: "backlight".into(),
            controller: panel.name.clone(),
            current: json!(panel.current()),
            choices: panel.choices(),
            unit: "%".into(),
            writable,
            restorable: false,
            readable: true,
            verified: true,
            status: if writable {
                Status::Available
            } else {
                Status::ReadOnly
            },
            updated_at: state.timestamp,
            ..Default::default()
        };
        if writable {
            *live = Some((cap.clone(), panel));
        }
        state.capabilities.push(cap);
    }
}

impl Platform {
    fn publish(
        &mut self,
        kernel: &Linux,
        state: &mut Snapshot,
        allow: bool,
        guard: &Legacy,
        settings: &crate::core::policy::Cooling,
    ) {
        let is_strix = crate::core::strix(state);
        let mut legacy = None;
        for chip in kernel.monitors(is_strix, guard, state.timestamp) {
            if chip.legacy_wmi {
                legacy = Some((chip.id.clone(), chip.timestamp));
            }
            hardware_monitor(state, chip);
        }
        let (ac, packs) = kernel.power();
        state.ac_connected = ac;
        for supply in packs {
            battery(state, supply);
        }
        self.controls = kernel.controls();
        for control in &self.controls {
            let capability = setting(control, allow, state.timestamp);
            state.controllers.push(capability.controller.clone());
            state.capabilities.push(capability);
        }
        self.lenovo = lenovo::probe(kernel, state, allow);
        self.charging = charging::probe(kernel, state, allow);
        self.asus = asus::probe(kernel, state, allow);
        self.cooling = crate::providers::strix::probe(kernel, state, allow, settings);
        monitor_devices(state, "linux");
        if let Some((source, timestamp)) = legacy {
            for cap in state.capabilities.iter_mut().filter(|c| c.source == source) {
                cap.condition = if timestamp == 0 {
                    "Legacy ASUS WMI polling can stop fans. Numeric reads are disabled"
                } else {
                    "Single ASUS WMI sample. Polling can stop fans. Check the sample timestamp"
                }
                .into();
            }
        }
    }

    fn graphics(
        &self,
        kernel: &Linux,
        cap: &Capability,
        target: Option<&Value>,
    ) -> Result<(), Failure> {
        if let Some(control) = self
            .lenovo
            .iter()
            .find(|c| c.capability == *cap && cap.kind == "gpu_switch")
        {
            return match target {
                Some(value) => control.check_gpu(kernel, value),
                None => control.verify_gpu_route(kernel),
            };
        }
        let control = self
            .asus
            .iter()
            .find(|c| c.capability == *cap && cap.kind == "gpu_switch")
            .ok_or_else(|| {
                Failure::new(
                    if target.is_some() { 6 } else { 12 },
                    "Stale or unverified GPU control",
                )
            })?;
        match target {
            Some(value) => control.check_gpu(kernel, value),
            None => control.verify_gpu_route(kernel),
        }
    }

    fn write(&self, kernel: &Linux, cap: &Capability, value: &Value) -> Result<(), Failure> {
        if let Some(control) = self.lenovo.iter().find(|c| c.capability == *cap) {
            return control.write(kernel, value);
        }
        if let Some(control) = self.charging.iter().find(|c| c.capability == *cap) {
            return control.write(kernel, value);
        }
        if let Some(control) = self.asus.iter().find(|c| c.capability == *cap) {
            return control.write(kernel, value);
        }
        if let Some(control) = self.cooling.iter().find(|c| c.capability == *cap) {
            return control.write(kernel, value);
        }
        // Resolve a trusted channel from the preceding probe. Do not trust
        // paths, limits, or permissions specified by the caller.
        let control = self
            .controls
            .iter()
            .find(|c| setting(c, true, cap.updated_at) == *cap)
            .ok_or_else(|| Failure::new(6, "Stale or unknown control"))?;
        let target = match control.channel {
            Channel::Profile => value.as_str().map(str::to_owned),
            Channel::Boost | Channel::IntelNoTurbo => value
                .as_bool()
                .map(|on| u8::from(on ^ (control.channel == Channel::IntelNoTurbo)).to_string()),
            _ => value.as_u64().map(|n| n.to_string()),
        }
        .ok_or_else(|| Failure::new(2, "Invalid value type"))?;
        kernel
            .apply(control, &target)
            .map_err(|err| match err.kind() {
                ErrorKind::PermissionDenied => Failure::new(4, "Kernel rejected control"),
                ErrorKind::WouldBlock => Failure::new(6, "Controller changed since probe"),
                ErrorKind::InvalidData => {
                    Failure::new(10, "CPU boost policy readback is inconsistent")
                }
                ErrorKind::UnexpectedEof => {
                    Failure::new(12, "CPU boost state could not be verified")
                }
                _ => Failure::new(8, "Hardware write failed"),
            })
    }
}

fn setting(control: &Control, enabled: bool, updated_at: u64) -> Capability {
    let (kind, device, driver) = match control.channel {
        Channel::Profile => ("performance_profile", "system", "platform_profile"),
        Channel::Boost => ("cpu_boost", "cpu", "cpufreq"),
        Channel::IntelNoTurbo => ("cpu_boost", "cpu", "intel_pstate"),
        Channel::AsusKeyboard => ("keyboard_backlight", "keyboard", "asus::kbd_backlight"),
        Channel::ThinkPadKeyboard => ("keyboard_backlight", "keyboard", "tpacpi::kbd_backlight"),
    };
    let current = match control.channel {
        Channel::Profile => json!(control.current),
        Channel::Boost | Channel::IntelNoTurbo => match control.current.as_deref() {
            Some(value @ ("0" | "1")) => {
                json!((value == "1") ^ (control.channel == Channel::IntelNoTurbo))
            }
            _ => Value::Null,
        },
        _ => json!(control.current.as_ref().and_then(|s| s.parse::<u32>().ok())),
    };
    let status = if control.boost_conflict {
        Status::Conflict
    } else if current.is_null() {
        if !control.permitted {
            Status::PermissionDenied
        } else {
            Status::Unavailable
        }
    } else if !control.verified {
        Status::Unverified
    } else if !enabled {
        Status::ReadOnly
    } else if !control.permitted {
        Status::PermissionDenied
    } else {
        Status::Available
    };
    let maximum = control.maximum.filter(|_| kind == "keyboard_backlight");
    Capability {
        id: format!("{driver}.{kind}"),
        kind: kind.into(),
        device: device.into(),
        controller: driver.into(),
        source: "sysfs".into(),
        choices: control.choices.clone(),
        min: maximum.map(|_| 0),
        max: maximum.map(i64::from),
        step: maximum.map(|_| 1),
        unit: if maximum.is_some() { "level" } else { "" }.into(),
        readable: !current.is_null(),
        writable: status == Status::Available,
        verified: control.verified,
        current,
        status,
        persistence: "runtime".into(),
        restorable: status == Status::Available,
        updated_at,
        ..Default::default()
    }
}

fn hardware_monitor(state: &mut Snapshot, chip: Monitor) {
    let cpu = chip.device == Device::Cpu;
    for sample in chip.readings {
        let (kind, unit, divisor) = match sample.kind {
            Input::Temperature => ("temperature", "°C", 1000.0),
            Input::Fan
                if chip.legacy_wmi
                    && sample.label.as_deref().is_some_and(|label| {
                        label.eq_ignore_ascii_case("AIO Pump RPM")
                            || label.eq_ignore_ascii_case("Water Pump RPM")
                    }) =>
            {
                ("pump", "RPM", 1.0)
            }
            Input::Fan => ("fan", "RPM", 1.0),
            Input::Power => ("power", "W", 1_000_000.0),
            Input::Voltage => ("voltage", "V", 1000.0),
            Input::Current => ("current", "A", 1000.0),
        };
        let mut sensor = reading(
            &format!("{}.{}", chip.id, sample.channel),
            if cpu { "cpu" } else { "motherboard" },
            sample.label.as_deref().unwrap_or(&sample.channel),
            kind,
            unit,
            &chip.id,
            sample.value.map(|n| n as f64 / divisor),
        );
        sensor.timestamp = chip.timestamp;
        if sample.denied {
            sensor.status = "permission_denied".into();
        } else if chip.legacy_wmi && sensor.value.is_some() {
            // Never feed a one-shot firmware snapshot into live alerts.
            sensor.status = "cached".into();
        }
        if cpu && let Some(value) = sensor.value {
            if kind == "temperature"
                && (sensor.name.starts_with("Package id")
                    || matches!(sensor.name.as_str(), "Tctl" | "Tdie"))
            {
                state.cpu.temperature_celsius = Some(
                    state
                        .cpu
                        .temperature_celsius
                        .map_or(value, |v| v.max(value)),
                );
            }
            if kind == "power" && sensor.name.starts_with("Package") {
                state.cpu.power_watts = Some(state.cpu.power_watts.unwrap_or_default() + value);
            }
        }
        state.sensors.push(sensor);
    }
    state.controllers.push(chip.id);
}

fn battery(state: &mut Snapshot, pack: Supply) {
    let units = |n: u64| n as f64 / 1_000_000.0;
    // Never divide a capacity in Ah by a design energy in Wh.
    let health = pack
        .energy_full_uwh
        .zip(pack.energy_design_uwh)
        .filter(|(_, design)| *design != 0)
        .or_else(|| {
            pack.charge_full_uah
                .zip(pack.charge_design_uah)
                .filter(|(_, design)| *design != 0)
        })
        .map(|(full, design)| full as f64 * 100.0 / design as f64);
    let battery = Battery {
        id: pack.slot,
        model: pack.model.unwrap_or_default(),
        status: pack.status.unwrap_or_default(),
        percent: pack.percent.map(f64::from),
        health_percent: health,
        power_watts: pack.power_uw.map(units),
        cycles: pack.cycles,
        full_wh: pack.energy_full_uwh.map(units),
        design_wh: pack.energy_design_uwh.map(units),
        remaining_wh: pack.energy_uwh.map(units),
        start: pack.start,
        end: pack.end,
    };
    for (kind, unit, number) in [
        ("power", "W", battery.power_watts),
        ("health", "%", battery.health_percent),
        ("voltage", "V", pack.voltage_uv.map(units)),
        (
            "temperature",
            "°C",
            pack.temp_decic.map(|n| n as f64 / 10.0),
        ),
    ] {
        if number.is_some() {
            state.sensors.push(reading(
                &format!("{}.{kind}", battery.id),
                &battery.id,
                &format!("{} {kind}", battery.id),
                kind,
                unit,
                "power_supply",
                number,
            ));
        }
    }
    if let Some(end) = battery.end {
        for (kind, current) in [
            ("battery_charge_limit", Some(json!(end))),
            (
                "battery_charge_threshold",
                battery.start.map(|start| json!([start, end])),
            ),
        ] {
            // The battery provider can promote this only after verifying the
            // driver, pack identity, independent addressing and limits.
            if let Some(current) = current {
                state.capabilities.push(Capability {
                    id: format!("{}.{kind}", battery.id),
                    kind: kind.into(),
                    device: battery.id.clone(),
                    source: "power_supply".into(),
                    controller: battery.id.clone(),
                    status: Status::ReadOnly,
                    unit: "%".into(),
                    current,
                    readable: true,
                    condition: "Battery identity and charge limits require device verification"
                        .into(),
                    updated_at: state.timestamp,
                    ..Default::default()
                });
            }
        }
    }
    state.batteries.push(battery);
}

#[cfg(test)]
mod tests;
