use super::{
    base, is_rog_notebook, monitor, reading,
    source::{self, Source},
};
use crate::core::{Battery, Capability, Failure, Gpu, Provider, Snapshot, Status, now_ms};
use crate::hal::{
    CpuTime, Identity,
    win32::{self, battery, devices, graphics::Driver, lenovo, storage},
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

/// Discovery without querying the power, graphics, battery or WMI providers.
pub(crate) fn local_laptop() -> Option<(crate::core::Device, crate::core::Board)> {
    let live = base(win32::identity(), None);
    supported_laptop(&live).then_some((live.device, live.motherboard))
}

pub(crate) fn matches_laptop(device: &crate::core::Device, board: &crate::core::Board) -> bool {
    local_laptop().is_some_and(|(live, motherboard)| {
        live.vendor == device.vendor && live.model == device.model && &motherboard == board
    })
}

#[derive(Default)]
struct Asus {
    gpu: Option<graphics::Control>,
    rog: Option<rog::Control>,
}

fn rog_input(state: &Snapshot) -> Snapshot {
    // Only charge and power limits use the pack and graphics inventory.
    let mut input = source::context(state);
    input.batteries.clone_from(&state.batteries);
    input.gpu.clone_from(&state.gpu);
    input
}

#[derive(Default)]
struct LenovoPm {
    light: Option<keyboard::Control>,
    charge: Option<thinkpad::Control>,
}

// Sample control data on the owning driver thread. Keep the original time
// across status queries so a cached value cannot confirm a later write.
struct Sample<T> {
    started: Instant,
    timestamp: u64,
    data: T,
}

impl<T> Sample<T> {
    fn read(
        slot: &mut Option<Self>,
        seconds: u64,
        timestamp: u64,
        read: impl FnOnce() -> T,
    ) -> &Self {
        if slot
            .as_ref()
            .is_some_and(|sample| sample.started.elapsed() >= Duration::from_secs(seconds))
        {
            *slot = None;
        }
        slot.get_or_insert_with(|| Self {
            started: Instant::now(),
            timestamp,
            data: read(),
        })
    }
}

#[derive(Default)]
struct Bios {
    sample: Option<Sample<Result<lenovo::Bios, lenovo::Error>>>,
    firmware: Option<firmware::Control>,
}

impl Bios {
    fn publish(&mut self, state: &mut Snapshot, allow: bool) {
        let sample = Sample::read(&mut self.sample, 15, state.timestamp, || {
            lenovo::read(firmware::thinkpad(state))
        });
        self.firmware = firmware::publish(
            state,
            &sample.data,
            allow,
            win32::graphics::local_console(),
            sample.timestamp,
        );
    }
}

pub struct Generic {
    allow_writes: bool,
    firmware_identity: Option<Identity>,
    asus: Source<Asus>,
    asus_keyboard: Source<Option<rog::Lighting>>,
    pm: Source<LenovoPm>,
    bios: Source<Bios>,
    panel: Source<brightness::Panel>,
    power: Source<power::Control>,
    previous: Option<CpuTime>,
    devices: Inventory<Snapshot>,
    machine: Inventory<storage::Inventory>,
    thermal: Inventory<Vec<(String, f64)>>,
    board: Inventory<strix::Sample>,
}

impl Generic {
    pub fn new(allow_writes: bool) -> Self {
        Self {
            allow_writes,
            firmware_identity: None,
            asus: Source::guarded(Driver::Asus),
            asus_keyboard: Source::guarded(Driver::AsusKeyboard),
            pm: Source::guarded(Driver::LenovoPm),
            bios: Source::guarded(Driver::LenovoBios),
            power: Source::guarded(Driver::PowerPlan),
            panel: Source::guarded(Driver::Backlight),
            previous: None,
            devices: Inventory::default(),
            machine: Inventory::default(),
            thermal: Inventory::default(),
            board: Inventory::default(),
        }
    }
}

impl<T: Default + Send + 'static> Source<T> {
    fn write(
        &mut self,
        cap: &Capability,
        write: impl FnOnce(&mut T, &Capability) -> Result<(), Failure> + Send + 'static,
    ) -> Result<(), Failure> {
        // A timeout returns control to the caller before the driver finishes.
        // Keep this operation alive on the thread that touches the hardware.
        #[cfg(feature = "desktop")]
        let write = {
            let activity = crate::desktop_policy::DESKTOP
                .begin()
                .ok_or_else(|| Failure::new(6, "Another controller owns this channel"))?;
            move |driver: &mut T, cap: &Capability| {
                let _activity = activity;
                write(driver, cap)
            }
        };
        self.control(cap, write)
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
        let power = win32::power();
        state.ac_connected = power.ac;
        let allow = self.allow_writes;
        let deadline = source::deadline();
        let vendor = state.device.vendor.to_ascii_lowercase();
        let is_lenovo = vendor.contains("lenovo");
        let management = is_lenovo || vendor.starts_with("asus");
        // The keyboard has its own HID collection. A slow or missing
        // firmware, battery or graphics interface must not hide it.
        let lighting = rog::uses_hid(&state).then(|| {
            self.asus_keyboard
                .begin(source::context(&state), move |slot, state| {
                    *slot = rog::Lighting::probe(state, allow);
                })
        });
        let plan = self
            .power
            .begin(source::context(&state), move |power, state| {
                power.publish(state, allow)
            });
        let panel = (state.device.kind == "laptop").then(|| {
            self.panel
                .begin(source::context(&state), move |panel, state| {
                    panel.publish(state, allow)
                })
        });
        let bios = is_lenovo.then(|| {
            self.bios
                .begin(source::context(&state), move |bios, state| {
                    bios.publish(state, allow)
                })
        });
        self.machine.start(300, storage::inventory);
        self.thermal.start(5, win32::thermal_zones);
        self.devices.start(60, move || device_inventory(management));
        // Only ThinkPad PM depends on the driver registry. Use one generation
        // for both the driver rows and the associated controls.
        let mut pm_input = source::context(&state);
        if is_lenovo {
            self.devices.append_devices(&mut state);
            pm_input.capabilities.extend(
                state
                    .capabilities
                    .iter()
                    .filter(|cap| cap.kind == "system_driver")
                    .cloned(),
            );
        }
        let pm = self.pm.begin(pm_input, move |pm, state| {
            batteries(state, power, battery::enumerate());
            if is_lenovo {
                pm.light = keyboard::publish(state, allow);
                pm.charge = thinkpad::publish(state, allow);
            }
        });
        if !is_lenovo {
            self.devices.append_devices(&mut state);
        }
        pm.finish(&mut state, deadline);
        // SCI settings share a driver with GPU mode. Start one serial scan
        // after the battery and graphics inputs, even when one timed out.
        let asus = is_rog_notebook(&state).then(|| {
            let until = source::deadline();
            let scan = self.asus.begin(rog_input(&state), move |asus, state| {
                *asus = Asus::default();
                if let Some(sci) = graphics::Sci::open(state, allow) {
                    asus.gpu = graphics::probe(state, &sci);
                    asus.rog = rog::publish(state, sci);
                }
            });
            (scan, until)
        });
        if let Some(data) = self.machine.latest(300) {
            state.storage.clone_from(&data.disks);
            if let Some(os) = &data.os {
                state.device.os.clone_from(os);
            }
            if let Some(version) = &data.version {
                state.device.kernel.clone_from(version);
            }
        }
        plan.finish(&mut state, deadline);
        if let Some(bios) = bios {
            bios.finish(&mut state, deadline);
        }
        if let Some(zones) = self.thermal.latest(5) {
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
        if let Some(panel) = panel {
            panel.finish(&mut state, deadline);
        }
        if let Some(lighting) = lighting {
            lighting.finish(&mut state, deadline);
        }
        strix::publish(&mut state, &mut self.board);
        if let Some((scan, until)) = asus {
            scan.finish(&mut state, until);
            rog::explain_missing(&mut state);
        }
        monitor(&mut state, "win32");
        Ok(state)
    }

    fn battery_identity(&mut self, cap: &Capability) -> Result<String, Failure> {
        self.pm.control(cap, |pm, cap| {
            pm.charge
                .as_ref()
                .ok_or_else(graphics::unsupported)?
                .battery_identity(cap)
        })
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
        let value = value.clone();
        if cap.id == firmware::GPU {
            return self.bios.control(cap, move |bios, cap| {
                bios.firmware
                    .as_ref()
                    .ok_or_else(graphics::unsupported)?
                    .apply(cap, &value, true)
            });
        }
        self.asus.control(cap, move |asus, cap| {
            asus.gpu
                .as_ref()
                .ok_or_else(graphics::unsupported)?
                .check(cap, &value)
        })
    }

    fn verify_gpu_route(&mut self, cap: &Capability) -> Result<(), Failure> {
        if cap.id == firmware::GPU {
            return self.bios.control(cap, |bios, cap| {
                bios.firmware
                    .as_ref()
                    .ok_or_else(graphics::unsupported)?
                    .route(cap)
            });
        }
        self.asus.control(cap, |asus, cap| {
            asus.gpu
                .as_ref()
                .ok_or_else(graphics::unsupported)?
                .verify_route(cap)
        })
    }

    fn gpu_processes(&mut self) -> Result<Value, Failure> {
        graphics::processes()
    }

    fn write(&mut self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        if !self.allow_writes {
            return Err(graphics::unsupported());
        }
        let value = value.clone();
        if cap.controller == "Lenovo PM Device"
            && matches!(
                cap.kind.as_str(),
                "battery_charge_threshold" | "battery_charge_limit"
            )
        {
            return self.pm.write(cap, move |pm, cap| {
                pm.charge
                    .take()
                    .ok_or_else(graphics::unsupported)?
                    .write(cap, &value)
            });
        }
        if cap.kind == "display_brightness" {
            return self
                .panel
                .write(cap, move |panel, cap| panel.write(cap, &value));
        }
        if cap.controller == "asus-sci" && cap.kind != "gpu_switch" {
            if cap.source == "HID" {
                return self.asus_keyboard.write(cap, move |slot, cap| {
                    slot.take()
                        .ok_or_else(graphics::unsupported)?
                        .write(cap, &value)
                });
            }
            return self.asus.write(cap, move |asus, cap| {
                asus.rog
                    .take()
                    .ok_or_else(graphics::unsupported)?
                    .write(cap, &value)
            });
        }
        if cap.kind == "keyboard_backlight" {
            return self.pm.write(cap, move |pm, cap| {
                pm.light
                    .take()
                    .ok_or_else(graphics::unsupported)?
                    .write(cap, &value)
            });
        }
        if matches!(cap.kind.as_str(), "performance_profile" | "cpu_boost") {
            return self
                .power
                .write(cap, move |power, cap| power.write(cap, &value));
        }
        if cap.kind == "firmware" || cap.id == firmware::GPU {
            return self.bios.write(cap, move |bios, cap| {
                let control = bios.firmware.take().ok_or_else(graphics::unsupported)?;
                bios.sample = None;
                control.apply(cap, &value, false)
            });
        }
        if cap.kind != "gpu_switch" {
            return Err(graphics::unsupported());
        }
        let result = self.asus.write(cap, move |asus, cap| {
            asus.gpu
                .take()
                .ok_or_else(graphics::unsupported)?
                .write(cap, &value)
        });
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
        self.start(seconds, scan);
        self.latest(seconds)
    }

    fn start(&mut self, seconds: u64, scan: impl FnOnce() -> T + Send + 'static) {
        // A completed scan can already be due for renewal when the tray
        // polls. Collect it before deciding whether to start another one.
        self.collect_sample(Duration::ZERO);
        if self.pending.is_none()
            && self
                .started
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(seconds))
        {
            let (tx, rx) = mpsc::sync_channel(1);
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
    }

    fn latest(&mut self, seconds: u64) -> Option<&T> {
        let lifetime = Duration::from_secs(seconds + 2);
        let wait = if self.data.is_none() {
            Duration::from_millis(if seconds <= 5 { 80 } else { 350 })
                .saturating_sub(self.started?.elapsed())
        } else {
            Duration::ZERO
        };
        self.collect_sample(wait);
        let (sampled, data) = self.data.as_ref()?;
        (sampled.elapsed() <= lifetime).then_some(data)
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

impl Inventory<Snapshot> {
    fn append_devices(&mut self, state: &mut Snapshot) {
        if let Some(data) = self.latest(60) {
            state.gpu.extend_from_slice(&data.gpu);
            state.controllers.extend_from_slice(&data.controllers);
            state.capabilities.extend_from_slice(&data.capabilities);
        }
    }
}

fn device_inventory(management: bool) -> Snapshot {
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
