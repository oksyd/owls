//! ASUS ROG graphics switching. Firmware flags determine the supported
//! endpoints. A fresh OS topology and client check is mandatory for writes.
use super::is_rog_notebook;
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::win32::{
        self,
        asus::{Change, Error, Flags, GpuStatus, Interface},
        display,
        graphics::{self, Adapter, Clients},
    },
};
use serde_json::{Value, json};
use std::{
    cell::OnceCell,
    time::{Duration, Instant},
};
use windows::Win32::Foundation::LUID;

const TOO_SLOW: &str = "GPU checks were too slow. Retry after checking the driver";
const CONSOLE: &str = "GPU switching requires the active local desktop session";
const DISPLAY: &str =
    "Cannot verify one internal display. Disconnect external displays and check the active console";
const MISSING: &str = "No ASUS GPU interface found. Check ATKACPI and ASUS WMI availability.";
const UNAVAILABLE: &str =
    "Could not open the ASUS firmware interface. Close other hardware tools and retry.";
const DENIED: &str = "ASUS firmware interface access denied";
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
    machine: [String; 5],
    wmi_instance: Option<String>,
}

impl Hardware {
    pub(super) fn identify(state: &Snapshot) -> Result<Self, (Status, &'static str)> {
        Ok(Self {
            machine: machine(state)?,
            wmi_instance: None,
        })
    }

    pub(super) fn check_identity(&self) -> Result<(), Failure> {
        let id = win32::identity();
        let machine = [
            id.vendor,
            id.model,
            id.board_vendor,
            id.board_model,
            id.bios,
        ]
        .map(Option::unwrap_or_default);
        if machine != self.machine {
            return Err(blocked(
                "ASUS hardware or firmware changed since the last probe",
            ));
        }
        Ok(())
    }

    pub(super) fn validate(&self, switching: bool) -> Result<Interface, Failure> {
        self.check_identity()?;
        let interface = if self.wmi_instance.is_some() {
            Interface::open_wmi(switching)
        } else {
            Interface::open(switching)
        }
        .map_err(|err| match err {
            Error::Denied => Failure::new(4, DENIED),
            Error::Missing => Failure::new(3, MISSING),
            _ => Failure::new(3, UNAVAILABLE),
        })?;
        if self.wmi_instance.as_deref() != interface.wmi_instance() {
            return Err(blocked("ASUS firmware interface changed. Preview again"));
        }
        Ok(interface)
    }
}

pub(super) struct Sci {
    pub interface: Interface,
    pub status: Status,
    pub hardware: Hardware,
    alternate: OnceCell<Result<Interface, Error>>,
}
impl Sci {
    // GPU and thermal discovery may independently need WMNB. Reuse the
    // session for this scan, but bind each command to its own proven path.
    pub(super) fn alternate(&self) -> Result<&Interface, Error> {
        if self.status == Status::PermissionDenied {
            return Err(Error::Denied);
        }
        if self.interface.wmi_instance().is_some() {
            return Err(Error::Missing);
        }
        self.alternate
            .get_or_init(|| Interface::open_wmi(self.status == Status::Available))
            .as_ref()
            .map_err(|&err| err)
    }

    pub(super) fn binding(&self, interface: &Interface) -> Hardware {
        Hardware {
            machine: self.hardware.machine.clone(),
            wmi_instance: interface.wmi_instance().map(str::to_owned),
        }
    }

    pub(super) fn open(state: &mut Snapshot, allow_writes: bool) -> Option<Self> {
        if !is_rog_notebook(state) {
            return None;
        }
        match Self::connect(state, allow_writes) {
            Ok(sci) => Some(sci),
            Err((status, reason)) => {
                if status == Status::PermissionDenied {
                    super::rog::thermal_denied(state);
                }
                state
                    .capabilities
                    .push(capability(state.timestamp, status, reason));
                None
            }
        }
    }

    fn connect(state: &Snapshot, allow_writes: bool) -> Result<Self, (Status, &'static str)> {
        // Localized Device Manager names and a cached inventory are useful
        // for diagnostics only. The live interface determines support.
        let mut hardware = Hardware::identify(state)?;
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
            Err(Error::Denied) if writable => (
                Interface::open(false).map_err(|_| (Status::PermissionDenied, DENIED))?,
                Status::PermissionDenied,
            ),
            Err(Error::Denied) => return Err((Status::PermissionDenied, DENIED)),
            Err(Error::Missing) => return Err((Status::Unavailable, MISSING)),
            Err(_) => return Err((Status::Unavailable, UNAVAILABLE)),
        };
        hardware.wmi_instance = interface.wmi_instance().map(str::to_owned);
        Ok(Self {
            interface,
            status,
            hardware,
            alternate: OnceCell::new(),
        })
    }
}

fn machine(state: &Snapshot) -> Result<[String; 5], (Status, &'static str)> {
    let board = &state.motherboard;
    if !is_rog_notebook(state)
        || !board.vendor.to_ascii_lowercase().starts_with("asus")
        || board.model.is_empty()
        || board.bios.is_empty()
    {
        return Err((
            Status::Unverified,
            "ROG notebook or firmware identity could not be verified.",
        ));
    }
    Ok([
        state.device.vendor.clone(),
        state.device.model.clone(),
        board.vendor.clone(),
        board.model.clone(),
        board.bios.clone(),
    ])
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

fn read_mode(timestamp: u64, status: Status, reading: GpuStatus) -> Capability {
    let mut cap = gpu_mode(timestamp, status, reading.flags());
    // An asserted Eco or discrete route identifies a mode independently.
    // A negative reading alone cannot distinguish Standard from the other
    // mode. Never enable a write based on an incomplete pair.
    let (mode, issue) = match (reading.eco, reading.mux) {
        (Ok(Some(eco)), Err(_)) => (
            eco.then_some("eco"),
            "Could not read the ASUS GPU MUX state",
        ),
        (Err(_), Ok(Some(hybrid))) => (
            (!hybrid).then_some("discrete"),
            "Could not read the ASUS Eco state",
        ),
        _ => return cap,
    };
    if cap.status == Status::Unverified {
        cap.condition = issue.into();
    }
    if let Some(mode) = mode {
        cap.current = json!(mode);
        cap.readable = true;
    }
    cap
}

pub(super) fn probe(state: &mut Snapshot, sci: &Sci) -> Option<Control> {
    let mut reading = sci.interface.gpu_status();
    let mut api = &sci.interface;
    // ATKACPI can open successfully without serving GPU requests. Probe
    // WMNB before selecting a control, leaving other SCI settings on ATK.
    if reading.needs_fallback()
        && let Ok(wmi) = sci.alternate()
    {
        let alternate = wmi.gpu_status();
        if reading.accepts(alternate) {
            reading = alternate;
            api = wmi;
        }
    }
    let mut capability = read_mode(state.timestamp, sci.status, reading);
    capability.source = api.source().into();
    if !capability.verified {
        state.capabilities.push(capability);
        return None;
    }
    state.capabilities.push(capability.clone());
    Some(Control {
        capability,
        flags: reading.flags().ok()?,
        hardware: sci.binding(api),
        power: state.ac_connected,
    })
}

pub(super) fn route(current: &str, check_clients: bool) -> Result<(), Failure> {
    if !graphics::local_console() {
        return Err(blocked(CONSOLE));
    }
    let owner = display::panel_owner().ok_or_else(|| blocked(DISPLAY))?;
    let request = if check_clients {
        Clients::Discrete
    } else {
        Clients::Skip
    };
    let adapters = graphics::adapters(request).ok_or_else(|| {
        blocked("Cannot verify the graphics adapters, driver state and GPU clients through DXCore")
    })?;
    topology(current, owner, &adapters)?;
    if check_clients {
        clients(current, &adapters)?;
    }
    if display::panel_owner() != Some(owner) || !graphics::local_console() {
        return Err(blocked(DISPLAY));
    }
    Ok(())
}

impl Control {
    fn live(&self, cap: &Capability, change: Option<Change>) -> Result<Interface, Failure> {
        let switching = change.is_some();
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
        // Only entering Eco removes a running adapter. A MUX request
        // selects the next boot route and leaves the current GPU in use.
        route(current, change == Some(Change::Eco(true)))?;
        if api.external_gpu() != Ok(false) {
            return Err(blocked(
                "Disconnect XG Mobile and verify external GPU status",
            ));
        }
        if api.gpu_status().flags() != Ok(self.flags)
            || (switching && win32::power().ac != self.power)
        {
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
        self.live(cap, None).map(|_| ())
    }

    fn preflight(
        &self,
        cap: &Capability,
        value: &Value,
    ) -> Result<(Interface, Change, Instant), Failure> {
        let deadline = Instant::now() + Duration::from_secs(1);
        let change = transition(self.flags, value, self.power)?;
        let api = self.live(cap, Some(change))?;
        // A stalled query must never lead to a late write after the worker timeout.
        if Instant::now() >= deadline {
            return Err(blocked(TOO_SLOW));
        }
        Ok((api, change, deadline))
    }

    pub(super) fn check(&self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        self.preflight(cap, value).map(|_| ())
    }

    pub(super) fn write(&self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        let (api, change, deadline) = self.preflight(cap, value)?;
        api.apply(change, deadline).map_err(|err| match err {
            Error::Changed => blocked(TOO_SLOW),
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
        if !verify_eco(
            self.flags,
            expected,
            || api.gpu_status().flags(),
            std::thread::sleep,
        ) {
            return Err(Failure::new(
                12,
                "ASUS GPU readback mismatch. Check GPU status before retrying",
            ));
        }
        Ok(())
    }
}

// Firmware can acknowledge DEVS before the new Eco flag is visible.
// Poll DSTS only while it still reports the original consistent flags.
fn verify_eco(
    previous: Flags,
    expected: Flags,
    mut read: impl FnMut() -> Result<Flags, Error>,
    mut sleep: impl FnMut(Duration),
) -> bool {
    for attempt in 0..=5 {
        match read() {
            Ok(flags) if flags == expected => return true,
            Ok(flags) if flags == previous && attempt < 5 => sleep(Duration::from_millis(100)),
            _ => return false,
        }
    }
    false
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
            rows.push(json!({"pid": pid, "device": adapter.id, "name": name, "integrated": adapter.integrated}));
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
    fn zephyrus_does_not_require_a_setupapi_name_or_version() {
        let mut state = zephyrus();
        let identity = machine(&state).unwrap();
        for name in ["ASUS System Control Interface V3", "ASUS ACPI", ""] {
            state.capabilities.push(Capability {
                kind: "system_driver".into(),
                controller: name.into(),
                status: Status::Unavailable,
                ..Default::default()
            });
            assert_eq!(machine(&state).unwrap(), identity);
        }
        state.motherboard.bios.clear();
        assert!(Sci::open(&mut state, true).is_none());
        assert_diagnostic(state.capabilities.last().unwrap(), Status::Unverified);
    }

    #[test]
    fn only_retry_delayed_eco_readback() {
        let mut values = [Ok(HYBRID), Ok(HYBRID), Ok(ECO)].into_iter();
        let mut waits = 0;
        assert!(verify_eco(
            HYBRID,
            ECO,
            || values.next().unwrap(),
            |_| waits += 1
        ));
        assert_eq!(waits, 2);
        assert!(!verify_eco(HYBRID, ECO, || Ok(DISCRETE), |_| panic!()));
        assert!(!verify_eco(
            HYBRID,
            ECO,
            || Err(Error::InvalidReply),
            |_| panic!()
        ));
        let mut count = 0;
        assert!(!verify_eco(ECO, HYBRID, || Ok(ECO), |_| count += 1));
        assert_eq!(count, 5);
    }

    #[test]
    fn zephyrus_preserves_an_asserted_eco_mode_if_mux_read_fails() {
        let read = |eco, mux| read_mode(1, Status::Available, GpuStatus { eco, mux });
        let on = Ok(Some(true));
        let off = Ok(Some(false));
        let bad = Err(Error::InvalidReply);
        let partial = read(on, bad);
        assert_eq!(partial.current, "eco");
        assert_eq!(partial.status, Status::Unverified);
        assert!(partial.readable && !partial.verified && !partial.writable);
        assert!(partial.choices.is_empty());
        assert_diagnostic(&read(off, bad), Status::Unverified);
        assert_diagnostic(&read(bad, on), Status::Unverified);
        assert_diagnostic(&read(on, off), Status::Conflict);
        assert_eq!(read(bad, off).current, "discrete");
        // Firmware without a MUX still supports live Eco switching.
        let available = read(off, Ok(None));
        assert_eq!(available.current, "hybrid");
        assert!(available.verified && available.writable);
        assert_eq!(available.choices, ["eco", "hybrid"]);
        assert_eq!(read(on, Ok(None)).current, "eco");
        assert_eq!(read(on, on).current, "eco");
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
