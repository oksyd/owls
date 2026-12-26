use super::{base, is_rog_notebook, monitor, reading};
use crate::core::{Battery, Capability, Failure, Gpu, Provider, Snapshot, Status, now_ms};
use crate::hal::{
    CpuTime, Identity,
    win32::{self, battery, devices, lenovo, storage},
};
use serde_json::{Value, json};
use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

mod brightness;
mod firmware;
mod graphics;
mod keyboard;
mod power;
mod rog;
mod strix;
mod thinkpad;

pub(crate) fn supported_laptop(state: &Snapshot) -> bool {
    is_rog_notebook(state) || firmware::thinkpad(state)
}

pub(crate) fn matches_laptop(device: &crate::core::Device, board: &crate::core::Board) -> bool {
    let live = base(win32::identity(), None);
    supported_laptop(&live)
        && live.device.vendor == device.vendor
        && live.device.model == device.model
        && &live.motherboard == board
}

pub struct Generic {
    allow_writes: bool,
    firmware_identity: Option<Identity>,
    gpu: Option<graphics::Control>,
    rog: Option<rog::Control>,
    panel: brightness::Panel,
    previous: Option<CpuTime>,
    devices: Inventory<Snapshot>,
    machine: Inventory<storage::Inventory>,
    thermal: Inventory<Vec<(String, f64)>>,
    board: Inventory<strix::Sample>,
    bios: Inventory<Result<lenovo::Bios, lenovo::Error>>,
    firmware: Option<firmware::Control>,
    power: power::Control,
    light: Option<keyboard::Control>,
    charge: Option<thinkpad::Control>,
}

impl Generic {
    pub fn new(allow_writes: bool) -> Self {
        Self {
            allow_writes,
            firmware_identity: None,
            gpu: None,
            rog: None,
            panel: Default::default(),
            previous: None,
            devices: Inventory::default(),
            machine: Inventory::default(),
            thermal: Inventory::default(),
            board: Inventory::default(),
            bios: Inventory::default(),
            firmware: None,
            power: power::Control::default(),
            light: None,
            charge: None,
        }
    }
}

impl Provider for Generic {
    fn probe(&mut self) -> Result<Snapshot, Failure> {
        // Only the periodic snapshot uses this cache. Hardware controls
        // perform their own fresh identity checks before writes.
        let mut identity = self
            .firmware_identity
            .get_or_insert_with(win32::snapshot_identity)
            .clone();
        identity.threads = win32::threads();
        let mut state = base(identity, win32::memory());
        let time = win32::cpu_time();
        state.cpu.utilization_percent = time.and_then(|v| v.utilization(self.previous));
        self.previous = time;
        if let Some(mhz) = state.cpu.threads.and_then(win32::frequency) {
            state.cpu.frequency_mhz = Some(mhz);
            state.sensors.push(reading(
                "cpu.frequency",
                "cpu",
                "CPU clock",
                "frequency",
                "MHz",
                "CallNtPowerInformation",
                Some(mhz),
            ));
        }
        batteries(&mut state, win32::power(), battery::enumerate());
        self.power.publish(&mut state, self.allow_writes);
        let vendor = state.device.vendor.to_ascii_lowercase();
        let is_lenovo = vendor.contains("lenovo");
        let management = is_lenovo || vendor.starts_with("asus");
        if let Some(data) = self.devices.refresh(60, move || {
            let mut data = Snapshot {
                timestamp: now_ms(),
                ..Default::default()
            };
            for gpu in devices::graphics() {
                driver(&mut data, gpu, true);
            }
            for panel in win32::display::active() {
                let size = panel
                    .resolution
                    .map(|(w, h)| format!("{w}×{h}"))
                    .unwrap_or_default();
                data.capabilities.push(Capability {
                    id: format!("{}.refresh", panel.id),
                    kind: "display_refresh_rate".into(),
                    device: panel.id,
                    controller: format!("{} {} {size}", panel.name, panel.connector)
                        .trim()
                        .into(),
                    source: "QueryDisplayConfig".into(),
                    current: json!((panel.hz * 1000.).round() / 1000.),
                    unit: "Hz".into(),
                    status: Status::ReadOnly,
                    readable: true,
                    verified: true,
                    updated_at: data.timestamp,
                    ..Default::default()
                });
            }
            if management {
                for device in devices::management() {
                    driver(&mut data, device, false);
                }
            }
            data
        }) {
            state.gpu.extend_from_slice(&data.gpu);
            state.controllers.extend_from_slice(&data.controllers);
            state.capabilities.extend_from_slice(&data.capabilities);
        }
        if let Some(data) = self.machine.refresh(300, storage::inventory) {
            state.storage.clone_from(&data.disks);
            if let Some(os) = &data.os {
                state.device.os.clone_from(os);
            }
            if let Some(version) = &data.version {
                state.device.kernel.clone_from(version);
            }
        }
        self.light = keyboard::publish(&mut state, self.allow_writes);
        self.charge = thinkpad::publish(&mut state, self.allow_writes);
        self.firmware = None;
        if is_lenovo {
            let thinkpad = firmware::thinkpad(&state);
            if let Some(bios) = self.bios.refresh(15, move || lenovo::read(thinkpad)) {
                self.firmware = firmware::publish(
                    &mut state,
                    bios,
                    self.allow_writes,
                    win32::graphics::local_console(),
                );
            }
        }
        if let Some(zones) = self.thermal.refresh(5, win32::thermal_zones) {
            for (i, (id, celsius)) in zones.iter().enumerate() {
                state.sensors.push(reading(
                    &format!("zone.{id}.temperature"),
                    &format!("zone-{id}"),
                    &format!("ACPI thermal zone {}", i + 1),
                    "temperature",
                    "°C",
                    "MSAcpi_ThermalZoneTemperature",
                    Some(*celsius),
                ));
            }
        }
        self.panel.publish(&mut state, self.allow_writes);
        strix::publish(&mut state, &mut self.board);
        self.gpu = None;
        self.rog = None;
        if let Some(sci) = graphics::Sci::open(&mut state, self.allow_writes) {
            self.gpu = graphics::probe(&mut state, &sci);
            self.rog = rog::publish(&mut state, sci);
        }
        monitor(&mut state, "win32");
        Ok(state)
    }

    fn battery_identity(&mut self, cap: &Capability) -> Result<String, Failure> {
        self.charge
            .as_ref()
            .ok_or_else(graphics::unsupported)?
            .battery_identity(cap)
    }

    fn begin_full(&mut self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        if cap.controller != "Lenovo PM Device"
            || cap.kind != "battery_charge_threshold"
            || value != &json!([99, 100])
            || win32::power().ac != Some(true)
        {
            return Err(graphics::unsupported());
        }
        self.write(cap, value)
    }

    fn check_gpu(&mut self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        if cap.id == firmware::GPU {
            return self
                .firmware
                .as_ref()
                .ok_or_else(graphics::unsupported)?
                .apply(cap, value, true);
        }
        self.gpu
            .as_ref()
            .ok_or_else(graphics::unsupported)?
            .check(cap, value)
    }

    fn verify_gpu_route(&mut self, cap: &Capability) -> Result<(), Failure> {
        if cap.id == firmware::GPU {
            return self
                .firmware
                .as_ref()
                .ok_or_else(graphics::unsupported)?
                .route(cap);
        }
        self.gpu
            .as_ref()
            .ok_or_else(graphics::unsupported)?
            .verify_route(cap)
    }

    fn gpu_processes(&mut self) -> Result<Value, Failure> {
        graphics::processes()
    }

    fn write(&mut self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        if !self.allow_writes {
            return Err(graphics::unsupported());
        }
        if cap.controller == "Lenovo PM Device"
            && matches!(
                cap.kind.as_str(),
                "battery_charge_threshold" | "battery_charge_limit"
            )
        {
            return self
                .charge
                .take()
                .ok_or_else(graphics::unsupported)?
                .write(cap, value);
        }
        if cap.kind == "display_brightness" {
            return self.panel.write(cap, value);
        }
        if cap.controller == "asus-sci" && cap.kind != "gpu_switch" {
            return self
                .rog
                .take()
                .ok_or_else(graphics::unsupported)?
                .write(cap, value);
        }
        if cap.kind == "keyboard_backlight" {
            return self
                .light
                .take()
                .ok_or_else(graphics::unsupported)?
                .write(cap, value);
        }
        if matches!(cap.kind.as_str(), "performance_profile" | "cpu_boost") {
            return self.power.write(cap, value);
        }
        if cap.kind == "firmware" || cap.id == firmware::GPU {
            let control = self.firmware.take().ok_or_else(graphics::unsupported)?;
            self.bios.invalidate();
            return control.apply(cap, value, false);
        }
        if cap.kind != "gpu_switch" {
            return Err(graphics::unsupported());
        }
        let result = self
            .gpu
            .take()
            .ok_or_else(graphics::unsupported)?
            .write(cap, value);
        // The set of present adapters changes when Eco is toggled.
        self.devices.invalidate();
        result
    }
}

fn batteries(state: &mut Snapshot, power: win32::Power, found: battery::Batteries) {
    state.ac_connected = power.ac;
    if found.packs.is_empty()
        && !found.external
        && let Some(percent) = power.percent
    {
        state.batteries.push(Battery {
            id: "battery-total".into(),
            percent: Some(percent.into()),
            status: if power.charging {
                "Charging"
            } else if power.ac == Some(false) {
                "Discharging"
            } else {
                "Unknown"
            }
            .into(),
            ..Default::default()
        });
    }
    for pack in found.packs {
        for (kind, unit, value) in [
            ("power", "W", pack.power_watts),
            ("health", "%", pack.health),
            ("voltage", "V", pack.volts),
            ("temperature", "°C", pack.temperature_celsius),
        ] {
            if value.is_some() {
                state.sensors.push(reading(
                    &format!("{}.{kind}", pack.id),
                    &pack.id,
                    &format!("{} {kind}", pack.id),
                    kind,
                    unit,
                    "Windows Battery API",
                    value,
                ));
            }
        }
        state.batteries.push(Battery {
            id: pack.id,
            model: pack.model,
            status: pack.status.into(),
            percent: pack.percent,
            health_percent: pack.health,
            power_watts: pack.power_watts,
            cycles: pack.cycles,
            full_wh: pack.full_wh,
            design_wh: pack.design_wh,
            remaining_wh: pack.remaining_wh,
            ..Default::default()
        });
    }
}

// SetupAPI and vendor WMI calls can outlive a telemetry poll. Isolate each
// inventory scan, expire stale samples, and allow only one outstanding
// job per source even when a third-party WMI provider never responds.
struct Inventory<T> {
    started: Option<Instant>,
    pending: Option<Receiver<T>>,
    data: Option<(Instant, T)>,
}

impl<T> Default for Inventory<T> {
    fn default() -> Self {
        Self {
            started: None,
            pending: None,
            data: None,
        }
    }
}

impl<T: Send + 'static> Inventory<T> {
    fn invalidate(&mut self) {
        self.data = None;
        self.started = None;
    }
    fn refresh(&mut self, seconds: u64, scan: impl FnOnce() -> T + Send + 'static) -> Option<&T> {
        self.refresh_with_grace(seconds, Duration::ZERO, scan)
            .map(|(_, value)| value)
    }

    fn refresh_with_grace(
        &mut self,
        seconds: u64,
        grace: Duration,
        scan: impl FnOnce() -> T + Send + 'static,
    ) -> Option<(Instant, &T)> {
        // A completed scan can already be due for renewal when the tray
        // polls. Collect it before deciding whether to start another one.
        self.collect_sample(Duration::ZERO);
        let lifetime = Duration::from_secs(seconds + 2);
        let mut wait = Duration::ZERO;
        if self.pending.is_none()
            && self
                .started
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(seconds))
        {
            let (tx, rx) = mpsc::sync_channel(1);
            if self.started.is_none() {
                wait = Duration::from_millis(if seconds <= 5 { 80 } else { 350 });
            } else if self
                .data
                .as_ref()
                .is_none_or(|(t, _)| t.elapsed() > lifetime)
            {
                // After sleep or a long tray interval, give the new scan a
                // bounded chance to finish without extending the old sample.
                wait = grace;
            }
            self.started = Some(Instant::now());
            if std::thread::Builder::new()
                .name("owls-inventory".into())
                .spawn(move || {
                    let _ = tx.send(scan());
                })
                .is_ok()
            {
                self.pending = Some(rx);
            }
        }
        self.collect_sample(wait);
        let (sampled, data) = self.data.as_ref()?;
        (sampled.elapsed() <= lifetime).then_some((*sampled, data))
    }

    fn collect_sample(&mut self, wait: Duration) {
        if let Some(rx) = &self.pending {
            match rx.recv_timeout(wait) {
                Ok(result) => {
                    if let Some(started) = self.started {
                        self.data = Some((started, result));
                    }
                    self.pending = None;
                }
                Err(RecvTimeoutError::Disconnected) => self.pending = None,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

fn driver(state: &mut Snapshot, device: devices::Device, graphics: bool) {
    let status = match device.state {
        devices::State::Started => Status::ReadOnly,
        devices::State::MissingDriver => Status::DriverMissing,
        devices::State::NotStarted => Status::Unavailable,
        devices::State::Unknown => Status::Unverified,
    };
    let id = if graphics {
        format!("gpu-{}", device.key)
    } else {
        format!("driver-{}", device.key)
    };
    state.capabilities.push(Capability {
        id: format!("{id}.driver"),
        kind: if graphics {
            "gpu_driver"
        } else {
            "system_driver"
        }
        .into(),
        controller: device.name.clone(),
        source: "SetupAPI".into(),
        device: id.clone(),
        current: if device.version.is_empty() {
            Value::Null
        } else {
            json!(device.version)
        },
        status,
        readable: !device.version.is_empty(),
        verified: status == Status::ReadOnly,
        updated_at: state.timestamp,
        ..Default::default()
    });
    if graphics {
        // DN_STARTED reports the driver's status only. It cannot tell us
        // whether an Optimus or hybrid graphics adapter is currently awake.
        state.gpu.push(Gpu {
            id,
            model: device.name,
            vram_bytes: device.vram_bytes,
            vendor: device.manufacturer,
            driver: device.version,
            state: if status == Status::ReadOnly {
                "unknown"
            } else {
                "unavailable"
            }
            .into(),
            ..Default::default()
        });
    } else {
        state.controllers.push(device.name);
    }
}

#[cfg(test)]
mod tests;
