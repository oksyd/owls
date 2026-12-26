//! ASUS ROG graphics switching. Firmware flags determine the supported
//! endpoints. A fresh OS topology and client check is mandatory for writes.
use super::is_rog_notebook;
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::win32::{
        self,
        asus::{Change, Error, Flags, Interface},
        devices::{self, asus_sci as sci},
        display,
        graphics::{self, Adapter, Clients},
    },
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::LUID;

const CONSOLE: &str = "GPU switching requires the active local desktop session";
const DISPLAY: &str =
    "Cannot verify one internal display. Disconnect external displays and check the active console";
const DRIVER: &str = "Check the ASUS System Control Interface driver";
const DENIED: &str = "ASUS System Control Interface access denied";
const FIRMWARE: &str = "Cannot verify the ASUS firmware response. Check GPU status";

pub(super) struct Control {
    capability: Capability,
    flags: Flags,
    hardware: Hardware,
    power: Option<bool>,
}

pub(super) fn unsupported() -> Failure {
    Failure::new(3, "No verified native control for this device")
}

fn blocked(reason: &str) -> Failure {
    Failure::new(6, reason)
}

fn observed(flags: Flags) -> Option<&'static str> {
    match (flags.eco, flags.hybrid_mux) {
        (None, None) | (Some(true), Some(false)) => None,
        (_, Some(false)) => Some("discrete"),
        (Some(true), _) => Some("eco"),
        _ => Some("hybrid"),
    }
}

fn choices(flags: Flags) -> Vec<String> {
    let mut modes = Vec::new();
    if flags.eco.is_some() {
        modes.push("eco".into());
    }
    modes.push("hybrid".into());
    if flags.hybrid_mux.is_some() {
        modes.push("discrete".into());
    }
    modes
}

fn transition(flags: Flags, target: &Value, power: Option<bool>) -> Result<Change, Failure> {
    let current = observed(flags).ok_or_else(unsupported)?;
    let target = target.as_str().ok_or_else(unsupported)?;
    let change = match (current, target) {
        ("hybrid", "eco") if flags.eco.is_some() => Change::Eco(true),
        ("eco", "hybrid") => Change::Eco(false),
        ("hybrid", "discrete") if flags.hybrid_mux.is_some() => Change::HybridMux(false),
        ("discrete", "hybrid") => Change::HybridMux(true),
        ("discrete", "eco") | ("eco", "discrete") => {
            return Err(blocked("Switch to Hybrid first"));
        }
        _ => return Err(unsupported()),
    };
    if power.is_none() {
        return Err(blocked("Cannot verify the power source"));
    }
    if matches!(change, Change::HybridMux(_)) && power != Some(true) {
        return Err(blocked("Connect AC power before switching the GPU MUX"));
    }
    Ok(change)
}

fn topology(current: &str, owner: LUID, adapters: &[Adapter]) -> Result<(), Failure> {
    if adapters.iter().any(|gpu| gpu.detachable) {
        return Err(blocked("Disconnect the external GPU first"));
    }
    let integrated = adapters.iter().filter(|a| a.integrated).count();
    let discrete = adapters.len() - integrated;
    let Some(panel) = adapters.iter().find(|a| a.luid == owner) else {
        return Err(blocked(DISPLAY));
    };
    match current {
        "hybrid" if (integrated, discrete) != (1, 1) || !panel.integrated => Err(blocked(
            "Hybrid mode requires an internal GPU driving the panel and one discrete GPU. Check Optimus mode",
        )),
        // Eco hides the discrete GPU. This direction can only enable it.
        "eco" if (integrated, discrete) != (1, 0) || !panel.integrated => {
            Err(blocked("GPU inventory does not match Eco mode"))
        }
        "discrete" if discrete != 1 || integrated > 1 || panel.integrated => {
            Err(blocked("Cannot verify the discrete display route"))
        }
        "hybrid" | "eco" | "discrete" => Ok(()),
        _ => Err(unsupported()),
    }
}

fn clients(current: &str, adapters: &[Adapter]) -> Result<(), Failure> {
    for gpu in adapters.iter().filter(|a| !a.integrated) {
        let Some(users) = &gpu.users else {
            return Err(blocked("Cannot verify GPU clients"));
        };
        // In Discrete mode desktop clients own the panel. Switching the
        // next boot to Hybrid leaves that display and the dGPU enabled.
        if current == "hybrid" && !users.is_empty() {
            return Err(blocked(
                "The discrete GPU is in use. Check GPU processes and close the applications first",
            ));
        }
    }
    Ok(())
}

fn capability(timestamp: u64, status: Status, reason: &str) -> Capability {
    Capability {
        id: "asus.gpu.mode".into(),
        kind: "gpu_switch".into(),
        device: "system".into(),
        controller: "asus-sci".into(),
        source: "ATKACPI".into(),
        status,
        condition: reason.into(),
        updated_at: timestamp,
        ..Default::default()
    }
}

#[derive(Clone)]
pub(super) struct Hardware {
    machine: [String; 4],
    driver: (String, String),
}

impl Hardware {
    pub(super) fn validate(&self, switching: bool) -> Result<Interface, Failure> {
        let id = win32::identity();
        let machine = [id.vendor, id.model, id.board_model, id.bios].map(Option::unwrap_or_default);
        let drivers = devices::management();
        let mut sci_drivers = drivers.iter().filter(|d| sci(&d.name));
        let driver = sci_drivers.next().ok_or_else(unsupported)?;
        if machine != self.machine
            || sci_drivers.next().is_some()
            || driver.state != devices::State::Started
            || self.driver.0 != format!("driver-{}", driver.key)
            || self.driver.1 != driver.version
        {
            return Err(blocked(
                "ASUS hardware or SCI driver changed since the last probe",
            ));
        }
        Interface::open(switching).map_err(|err| match err {
            Error::Denied => Failure::new(4, DENIED),
            _ => unsupported(),
        })
    }
}

pub(super) struct Sci {
    pub interface: Interface,
    pub status: Status,
    pub hardware: Hardware,
}
impl Sci {
    pub(super) fn open(state: &mut Snapshot, allow_writes: bool) -> Option<Self> {
        if !is_rog_notebook(state) {
            return None;
        }
        match Self::connect(state, allow_writes) {
            Ok(sci) => Some(sci),
            Err((status, reason)) => {
                state
                    .capabilities
                    .push(capability(state.timestamp, status, reason));
                None
            }
        }
    }

    fn connect(state: &Snapshot, allow_writes: bool) -> Result<Self, (Status, &'static str)> {
        let board = &state.motherboard;
        if !board.vendor.to_ascii_lowercase().starts_with("asus")
            || board.model.is_empty()
            || board.bios.is_empty()
        {
            return Err((
                Status::Unverified,
                "ROG notebook, graphics driver or firmware identity could not be verified.",
            ));
        }
        let mut drivers = state
            .capabilities
            .iter()
            .filter(|c| c.kind == "system_driver" && sci(&c.controller));
        // The initial inventory may still be pending. Only SetupAPI can
        // positively identify a missing driver.
        let driver = drivers.next().ok_or((Status::Unavailable, DRIVER))?;
        if drivers.next().is_some() {
            return Err((Status::Unverified, DRIVER));
        }
        if !driver.verified || driver.status != Status::ReadOnly {
            let status = match driver.status {
                Status::DriverMissing | Status::Unavailable => driver.status,
                _ => Status::Unverified,
            };
            return Err((status, DRIVER));
        }
        let version = driver
            .current
            .as_str()
            .filter(|v| !v.is_empty())
            .ok_or((Status::Unverified, DRIVER))?;
        let console = graphics::local_console();
        let writable = allow_writes && console;
        let (interface, status) = match Interface::open(writable) {
            Ok(api) => (
                api,
                match (allow_writes, console) {
                    (false, _) => Status::ReadOnly,
                    (true, false) => Status::Blocked,
                    (true, true) => Status::Available,
                },
            ),
            Err(Error::Denied) if writable => {
                let read =
                    Interface::open(false).map_err(|_| (Status::PermissionDenied, DENIED))?;
                (read, Status::PermissionDenied)
            }
            Err(Error::Denied) => return Err((Status::PermissionDenied, DENIED)),
            Err(_) => {
                return Err((
                    Status::Unavailable,
                    "ASUS System Control Interface unavailable",
                ));
            }
        };
        Ok(Self {
            interface,
            status,
            hardware: Hardware {
                machine: [
                    state.device.vendor.clone(),
                    state.device.model.clone(),
                    state.motherboard.model.clone(),
                    state.motherboard.bios.clone(),
                ],
                driver: (driver.device.clone(), version.to_owned()),
            },
        })
    }
}

fn gpu_mode(timestamp: u64, status: Status, result: Result<Flags, Error>) -> Capability {
    let flags = match result {
        Ok(flags) => flags,
        Err(Error::Denied) => return capability(timestamp, Status::PermissionDenied, DENIED),
        Err(_) => return capability(timestamp, Status::Unverified, FIRMWARE),
    };
    let Some(current) = observed(flags) else {
        return if flags.eco.is_none() && flags.hybrid_mux.is_none() {
            capability(
                timestamp,
                Status::Unavailable,
                "ASUS firmware reports no GPU switching modes",
            )
        } else {
            capability(
                timestamp,
                Status::Conflict,
                "Check for a pending firmware restart or an external GPU.",
            )
        };
    };
    let reason = match status {
        Status::Blocked => CONSOLE,
        Status::PermissionDenied => DENIED,
        _ => "",
    };
    Capability {
        current: json!(current),
        choices: choices(flags),
        readable: true,
        writable: status == Status::Available,
        verified: true,
        ..capability(timestamp, status, reason)
    }
}

pub(super) fn probe(state: &mut Snapshot, sci: &Sci) -> Option<Control> {
    let flags = sci.interface.flags();
    let capability = gpu_mode(state.timestamp, sci.status, flags);
    if !capability.verified {
        state.capabilities.push(capability);
        return None;
    }
    state.capabilities.push(capability.clone());
    Some(Control {
        capability,
        flags: flags.ok()?,
        hardware: sci.hardware.clone(),
        power: state.ac_connected,
    })
}

pub(super) fn route(current: &str, switching: bool) -> Result<(), Failure> {
    if !graphics::local_console() {
        return Err(blocked(CONSOLE));
    }
    let owner = display::panel_owner().ok_or_else(|| blocked(DISPLAY))?;
    let request = if switching {
        Clients::Discrete
    } else {
        Clients::Skip
    };
    let adapters = graphics::adapters(request).ok_or_else(|| {
        blocked("Cannot verify the graphics adapters, driver state and GPU clients through DXCore")
    })?;
    topology(current, owner, &adapters)?;
    if switching {
        clients(current, &adapters)?;
    }
    if display::panel_owner() != Some(owner) || !graphics::local_console() {
        return Err(blocked(DISPLAY));
    }
    Ok(())
}

impl Control {
    fn live(&self, cap: &Capability, switching: bool) -> Result<Interface, Failure> {
        if &self.capability != cap
            || !cap.readable
            || !cap.verified
            || (switching && (!cap.writable || cap.status != Status::Available))
        {
            return Err(unsupported());
        }
        let current = observed(self.flags).ok_or_else(unsupported)?;
        if !graphics::local_console() {
            return Err(blocked(CONSOLE));
        }
        let api = self.hardware.validate(switching)?;
        route(current, switching)?;
        if api.external_gpu() != Ok(false) {
            return Err(blocked(
                "Disconnect XG Mobile and verify external GPU status",
            ));
        }
        if api.flags() != Ok(self.flags) || (switching && win32::power().ac != self.power) {
            return Err(blocked("GPU mode or power source changed. Preview again"));
        }
        Ok(api)
    }

    pub(super) fn verify_route(&self, cap: &Capability) -> Result<(), Failure> {
        if self.flags.hybrid_mux.is_none()
            || !matches!(cap.current.as_str(), Some("hybrid" | "discrete"))
        {
            return Err(unsupported());
        }
        self.live(cap, false).map(|_| ())
    }

    fn preflight(&self, cap: &Capability, value: &Value) -> Result<(Interface, Change), Failure> {
        let started = Instant::now();
        let change = transition(self.flags, value, self.power)?;
        let api = self.live(cap, true)?;
        // A stalled query must never lead to a late write after the worker timeout.
        if started.elapsed() >= Duration::from_secs(1) {
            return Err(blocked(
                "GPU checks were too slow. Retry after checking the driver",
            ));
        }
        Ok((api, change))
    }

    pub(super) fn check(&self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        self.preflight(cap, value).map(|_| ())
    }

    pub(super) fn write(&self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        let (api, change) = self.preflight(cap, value)?;
        api.apply(change).map_err(|err| match err {
            Error::Rejected => Failure::new(8, "ASUS firmware rejected the GPU change"),
            _ => Failure::new(12, FIRMWARE),
        })?;
        let Change::Eco(eco) = change else {
            return Err(Failure::new(
                7,
                "GPU MUX request accepted. Restart to verify the display route",
            ));
        };
        let expected = Flags {
            eco: Some(eco),
            ..self.flags
        };
        if api.flags() != Ok(expected) {
            return Err(Failure::new(
                12,
                "ASUS GPU readback mismatch. Check GPU status before retrying",
            ));
        }
        Ok(())
    }
}

pub(super) fn processes() -> Result<Value, Failure> {
    let mut adapters = graphics::adapters(Clients::All)
        .ok_or_else(|| Failure::new(3, "GPU client enumeration unavailable through DXCore"))?;
    adapters.sort_by_key(|a| a.integrated);
    let mut rows = Vec::new();
    for adapter in adapters {
        for pid in adapter.users.ok_or_else(unsupported)? {
            if rows.len() >= 128 {
                return Ok(Value::Array(rows));
            }
            let name = graphics::image_name(pid).unwrap_or_default();
            rows.push(json!({"pid": pid, "device": adapter.id, "name": name}));
        }
    }
    Ok(Value::Array(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HYBRID: Flags = Flags {
        eco: Some(false),
        hybrid_mux: Some(true),
    };
    const ECO: Flags = Flags {
        eco: Some(true),
        ..HYBRID
    };
    const DISCRETE: Flags = Flags {
        hybrid_mux: Some(false),
        ..HYBRID
    };

    fn gpu(id: u32, integrated: bool) -> Adapter {
        Adapter {
            id: id.to_string(),
            luid: LUID {
                LowPart: id,
                HighPart: 0,
            },
            integrated,
            detachable: false,
            users: None,
        }
    }

    fn zephyrus() -> Snapshot {
        let mut snapshot = Snapshot::default();
        snapshot.device.vendor = "ASUSTeK COMPUTER INC.".into();
        snapshot.motherboard.vendor = snapshot.device.vendor.clone();
        snapshot.device.model = "ROG_Zephyrus_M16_GU604VI".into();
        snapshot.device.kind = "laptop".into();
        snapshot.motherboard.model = "GU604VI".into();
        snapshot.motherboard.bios = "1.0".into();
        snapshot
    }

    #[test]
    fn rog_requires_a_laptop_and_a_distinct_family_name() {
        let mut snapshot = zephyrus();
        assert!(is_rog_notebook(&snapshot));
        snapshot.device.model = "ROG Zephyrus G14".into();
        assert!(is_rog_notebook(&snapshot));
        snapshot.device.kind = "desktop".into();
        assert!(!is_rog_notebook(&snapshot));
        snapshot.device.kind = "laptop".into();
        for model in ["ROG Xbox Ally X", "TUF Gaming", "FROG_GU604VI"] {
            snapshot.device.model = model.into();
            assert!(!is_rog_notebook(&snapshot));
            assert!(Sci::open(&mut snapshot, true).is_none());
            assert!(snapshot.capabilities.is_empty());
        }
        snapshot.device.model = "ROG".into();
        snapshot.motherboard.model = "RC72LA".into();
        assert!(!is_rog_notebook(&snapshot));
    }

    fn assert_diagnostic(cap: &Capability, expected: Status) {
        assert_eq!(cap.kind, "gpu_switch");
        assert_eq!(cap.status, expected);
        assert!(!cap.condition.is_empty());
        assert!(cap.current.is_null() && cap.choices.is_empty());
        assert!(!cap.verified && !cap.readable && !cap.writable);
    }

    #[test]
    fn incomplete_identity_or_driver_reports_why_switching_is_unavailable() {
        let mut state = zephyrus();
        state.motherboard.bios.clear();
        assert!(Sci::open(&mut state, true).is_none());
        assert_diagnostic(&state.capabilities[0], Status::Unverified);

        let mut state = zephyrus();
        assert!(Sci::open(&mut state, false).is_none());
        assert_diagnostic(&state.capabilities[0], Status::Unavailable);
        let mut driver = Capability {
            kind: "system_driver".into(),
            controller: "ASUS System Control Interface V3".into(),
            status: Status::DriverMissing,
            ..Default::default()
        };
        state.capabilities = vec![driver.clone()];
        assert!(Sci::open(&mut state, true).is_none());
        assert_diagnostic(&state.capabilities[1], Status::DriverMissing);
        driver.status = Status::ReadOnly;
        driver.verified = true;
        state.capabilities = vec![driver.clone()];
        assert!(Sci::open(&mut state, true).is_none());
        assert_diagnostic(&state.capabilities[1], Status::Unverified);
        driver.current = json!("3.0");
        state.capabilities = vec![driver.clone(), driver];
        assert!(Sci::open(&mut state, true).is_none());
        assert_diagnostic(&state.capabilities[2], Status::Unverified);
    }

    #[test]
    fn failed_gpu_reads_never_invent_a_mode_or_offer_writes() {
        for (result, expected) in [
            (Err(Error::Denied), Status::PermissionDenied),
            (Err(Error::InvalidReply), Status::Unverified),
            (Err(Error::Unavailable), Status::Unverified),
            (
                Ok(Flags {
                    eco: None,
                    hybrid_mux: None,
                }),
                Status::Unavailable,
            ),
            (
                Ok(Flags {
                    eco: Some(true),
                    ..DISCRETE
                }),
                Status::Conflict,
            ),
        ] {
            assert_diagnostic(&gpu_mode(1, Status::Available, result), expected);
        }
        let read = gpu_mode(1, Status::PermissionDenied, Ok(HYBRID));
        assert_eq!(read.current, "hybrid");
        assert_eq!(read.condition, DENIED);
        assert!(read.readable && read.verified && !read.writable);
    }

    #[test]
    fn expose_only_physical_modes_with_consistent_firmware_support() {
        assert_eq!(
            observed(Flags {
                eco: None,
                hybrid_mux: None
            }),
            None
        );
        assert_eq!(
            observed(Flags {
                eco: Some(true),
                ..DISCRETE
            }),
            None
        );
        assert_eq!(observed(HYBRID), Some("hybrid"));
        assert_eq!(observed(ECO), Some("eco"));
        assert_eq!(observed(DISCRETE), Some("discrete"));
        assert_eq!(choices(HYBRID), ["eco", "hybrid", "discrete"]);
        assert_eq!(
            choices(Flags {
                eco: None,
                ..HYBRID
            }),
            ["hybrid", "discrete"]
        );
        assert_eq!(
            choices(Flags {
                hybrid_mux: None,
                ..HYBRID
            }),
            ["eco", "hybrid"]
        );
        assert!(transition(HYBRID, &json!("auto"), Some(true)).is_err());
    }

    #[test]
    fn only_adjacent_modes_with_known_and_sufficient_power() {
        for (from, to, expected) in [
            (ECO, "hybrid", Change::Eco(false)),
            (HYBRID, "eco", Change::Eco(true)),
            (HYBRID, "discrete", Change::HybridMux(false)),
            (DISCRETE, "hybrid", Change::HybridMux(true)),
        ] {
            let value = json!(to);
            assert_eq!(transition(from, &value, Some(true)).unwrap(), expected);
            assert_eq!(
                transition(from, &value, Some(false)).is_ok(),
                matches!(expected, Change::Eco(_))
            );
            assert_eq!(transition(from, &value, None).unwrap_err().code, 6);
        }
        for (from, to) in [(ECO, "discrete"), (DISCRETE, "eco")] {
            assert_eq!(
                transition(from, &json!(to), Some(true)).unwrap_err().code,
                6
            );
        }
    }

    #[test]
    fn boot_route_must_match_the_active_internal_panel() {
        let mut pair = [gpu(1, true), gpu(2, false)];
        let integrated = pair[0].luid;
        let discrete = pair[1].luid;
        assert!(topology("hybrid", integrated, &pair).is_ok());
        assert!(topology("hybrid", discrete, &pair).is_err());
        assert!(topology("discrete", discrete, &pair).is_ok());
        assert!(topology("discrete", integrated, &pair).is_err());
        assert!(topology("hybrid", LUID::default(), &pair).is_err());
        assert!(topology("hybrid", integrated, &pair[..1]).is_err());
        assert!(topology("hybrid", discrete, &pair[1..]).is_err());
        assert!(topology("eco", integrated, &pair[..1]).is_ok());
        assert!(topology("eco", integrated, &pair).is_err());
        pair[1].detachable = true;
        assert!(topology("hybrid", integrated, &pair).is_err());
        assert!(topology("discrete", discrete, &pair[1..]).is_err());
    }

    #[test]
    fn require_complete_client_list_and_idle_discrete_gpu_before_leaving_hybrid() {
        let mut pair = [gpu(1, true), gpu(2, false)];
        assert!(clients("hybrid", &pair).is_err());
        assert!(clients("discrete", &pair).is_err());
        pair[1].users = Some(vec![]);
        assert!(clients("hybrid", &pair).is_ok());
        pair[1].users = Some(vec![42]);
        assert!(clients("hybrid", &pair).is_err());
        assert!(clients("discrete", &pair).is_ok());
    }
}
