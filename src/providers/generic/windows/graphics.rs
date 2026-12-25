//! ASUS ROG graphics switching. Firmware flags determine the supported
//! endpoints. A fresh OS topology and client check is mandatory for writes.
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::win32::{
        self,
        asus::{Change, Error, Flags, Interface},
        devices, display,
        graphics::{self, Adapter, Clients},
    },
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::LUID;

const CONSOLE: &str = "GPU switching needs the local console. Run the authorized Owls daemon in the active desktop session";
const DISPLAY: &str =
    "Cannot verify one internal display. Disconnect external displays and check the active console";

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

fn rog(state: &Snapshot) -> bool {
    let device = &state.device;
    device.kind == "laptop"
        && device.vendor.to_ascii_lowercase().starts_with("asus")
        // ROG Ally handhelds report laptop chassis on some firmware. Their
        // MCU power policy depends on the HID driver and MCU firmware level.
        && !device.model.to_ascii_lowercase().contains("ally")
        && !["RC71L","RC72L"].iter().any(|code|state.motherboard.model.to_ascii_uppercase().starts_with(code))
        && device
            .model
            .split_ascii_whitespace()
            .any(|s| s.eq_ignore_ascii_case("ROG"))
        && state
            .motherboard
            .vendor
            .to_ascii_lowercase()
            .starts_with("asus")
        && !state.motherboard.model.is_empty()
        && !state.motherboard.bios.is_empty()
}

fn sci(name: &str) -> bool {
    name.to_ascii_lowercase()
        .starts_with("asus system control interface")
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
            Error::Denied => Failure::new(4, "ASUS System Control Interface access denied"),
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
    pub(super) fn open(state: &Snapshot, allow_writes: bool) -> Option<Self> {
        if !rog(state) {
            return None;
        }
        let mut drivers = state
            .capabilities
            .iter()
            .filter(|c| c.kind == "system_driver" && sci(&c.controller));
        let driver = drivers.next()?;
        if drivers.next().is_some() || !driver.verified || driver.status != Status::ReadOnly {
            return None;
        }
        let driver = (driver.device.clone(), driver.current.as_str()?.to_owned());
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
                (Interface::open(false).ok()?, Status::PermissionDenied)
            }
            Err(_) => return None,
        };
        Some(Self {
            interface,
            status,
            hardware: Hardware {
                machine: [
                    state.device.vendor.clone(),
                    state.device.model.clone(),
                    state.motherboard.model.clone(),
                    state.motherboard.bios.clone(),
                ],
                driver,
            },
        })
    }
}

pub(super) fn probe(state: &mut Snapshot, sci: &Sci) -> Option<Control> {
    let interface = &sci.interface;
    let status = sci.status;
    let flags = interface.flags().ok()?;
    let current = observed(flags)?;
    let capability = Capability {
        id: "asus.gpu.mode".into(),
        kind: "gpu_switch".into(),
        device: "system".into(),
        controller: "asus-sci".into(),
        source: "ATKACPI".into(),
        status,
        current: json!(current),
        choices: choices(flags),
        condition: if status == Status::Blocked {
            CONSOLE.into()
        } else {
            String::new()
        },
        readable: true,
        writable: status == Status::Available,
        verified: true,
        updated_at: state.timestamp,
        ..Default::default()
    };
    state.capabilities.push(capability.clone());
    Some(Control {
        capability,
        flags,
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
            _ => Failure::new(
                12,
                "Cannot verify the ASUS firmware response. Check GPU status",
            ),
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

    #[test]
    fn rog_requires_a_known_laptop_board_and_family() {
        let mut snapshot = Snapshot::default();
        snapshot.device.vendor = "ASUSTeK COMPUTER INC.".into();
        snapshot.motherboard.vendor = snapshot.device.vendor.clone();
        snapshot.device.model = "ROG Zephyrus G14".into();
        snapshot.device.kind = "laptop".into();
        snapshot.motherboard.model = "GA403".into();
        snapshot.motherboard.bios = "1.0".into();
        assert!(rog(&snapshot));
        snapshot.device.kind = "desktop".into();
        assert!(!rog(&snapshot));
        snapshot.device.kind = "laptop".into();
        snapshot.device.model = "ROG Xbox Ally X".into();
        assert!(!rog(&snapshot));
        snapshot.device.model = "TUF Gaming".into();
        assert!(!rog(&snapshot));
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
