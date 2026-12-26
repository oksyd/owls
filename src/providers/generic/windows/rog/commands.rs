//! Single-use commands. Neither the last request nor a firmware presence
//! flag is a measurement. Only the engine may acknowledge these requests.
use super::{
    Capability, Error, Failure, Hardware, Instant, Sci, Snapshot, Status, Value, graphics,
    unsupported,
};
use crate::hal::{
    rog::{Policy, m16, thermal_interface},
    win32::{
        self,
        asus::{Command, Limit},
        battery,
    },
};

// Keep each precondition with the command that actually depends on it.
enum Target {
    Thermal(Hardware, Policy),
    ChargeLimit(Option<bool>),
    Power(Limit, String),
}

#[derive(Default)]
pub(super) struct Commands {
    entries: Vec<(Capability, Target)>,
}

pub(super) fn command(
    kind: &str,
    device: &str,
    source: &str,
    status: Status,
    timestamp: u64,
) -> Capability {
    let key = if matches!(
        kind,
        "cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target"
    ) {
        device
    } else {
        kind
    };
    Capability {
        id: format!("asus.{key}"),
        kind: kind.into(),
        device: device.into(),
        source: source.into(),
        controller: "asus-sci".into(),
        verified: true,
        writable: status == Status::Available,
        persistence: "command".into(),
        updated_at: timestamp,
        status,
        ..Default::default()
    }
}

pub(super) fn range(cap: &mut Capability, (min, max): (i64, i64), step: i64, unit: &str) {
    cap.min = Some(min);
    cap.max = Some(max);
    cap.step = Some(step);
    cap.unit = unit.into();
}

fn physical_pack(id: &str) -> bool {
    id.strip_prefix("battery-")
        .is_some_and(|key| key.len() == 16 && key.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn thermal_profile(
    source: &str,
    status: Status,
    timestamp: u64,
    ac: Option<bool>,
    policy: Policy,
) -> Capability {
    let mut cap = command("thermal_profile", "system", source, status, timestamp);
    cap.condition = match policy {
        Policy::Rog => "",
        Policy::Vivo => "Using the alternate ASUS performance interface.",
        Policy::M16 => crate::core::safety::ROG_UNCONFIRMED,
    }
    .into();
    cap.choices = vec!["silent".into(), "balanced".into()];
    if ac == Some(true) {
        cap.choices.push("turbo".into());
    }
    cap
}

pub(super) fn publish(state: &mut Snapshot, sci: &Sci) -> Commands {
    let mut commands = Commands::default();
    let ac = state.ac_connected;
    let timestamp = state.timestamp;
    let api = &sci.interface;
    let allow_m16 = m16(&state.device.model, &state.motherboard.model);
    match thermal_interface(
        api,
        || sci.alternate(),
        |iface| iface.thermal_policy(allow_m16),
    ) {
        Ok(Some((interface, policy))) => {
            let cap = thermal_profile(interface.source(), sci.status, timestamp, ac, policy);
            commands.offer(
                &mut state.capabilities,
                cap,
                Target::Thermal(sci.binding(interface), policy),
            );
        }
        Err(Error::Denied) => super::thermal_denied(state),
        _ => {}
    }

    // Only charge and board-specific power limits depend on the pack.
    let [pack] = state.batteries.as_slice() else {
        return commands;
    };
    if api.wmi_instance().is_some() || !physical_pack(&pack.id) {
        return commands;
    }
    let firmware =
        |kind: &str, device: &str| command(kind, device, "ATKACPI", sci.status, timestamp);
    if api.supports(Command::ChargeLimit)
        && battery::primary().is_some_and(|(primary, _)| primary.id == pack.id)
    {
        let mut cap = firmware("battery_charge_limit", &pack.id);
        range(&mut cap, (60, 100), 20, "%");
        commands.offer(&mut state.capabilities, cap, Target::ChargeLimit(ac));
    }
    if ac == Some(true) && api.external_gpu() == Ok(false) {
        let nvidia = state.gpu.iter().any(|gpu| {
            gpu.vendor.to_ascii_lowercase().contains("nvidia")
                && !gpu.driver.is_empty()
                && gpu.state != "unavailable"
        });
        for limit in Limit::for_board(&state.motherboard.model) {
            let cmd = Command::Power(limit);
            if (limit.nvidia() && !nvidia) || !api.supports(cmd) {
                continue;
            }
            let mut cap = firmware(limit.kind(), limit.device());
            let unit = if limit.kind() == "gpu_temperature_target" {
                "°C"
            } else {
                "W"
            };
            range(&mut cap, limit.bounds(), 1, unit);
            commands.offer(
                &mut state.capabilities,
                cap,
                Target::Power(limit, pack.id.clone()),
            );
        }
    }
    commands
}

fn integer(value: &Value) -> Result<u32, Failure> {
    value
        .as_u64()
        .and_then(|n| n.try_into().ok())
        .ok_or_else(unsupported)
}

fn internal_nvidia() -> bool {
    let Some(adapters) = graphics::adapters(graphics::Clients::Skip) else {
        return false;
    };
    if adapters.iter().any(|gpu| gpu.detachable) {
        return false;
    }
    let mut discrete = adapters.iter().filter(|gpu| !gpu.integrated);
    let Some(gpu) = discrete.next() else {
        return false;
    };
    discrete.next().is_none()
        && win32::devices::graphics().iter().any(|device| {
            matches!(device.pci, Some((0x10de, _)))
                && device.state == win32::devices::State::Started
                && !device.version.is_empty()
                && gpu.id == format!("gpu-{}", device.key)
        })
}

impl Commands {
    fn offer(&mut self, caps: &mut Vec<Capability>, cap: Capability, target: Target) {
        if cap.writable {
            self.entries.push((cap.clone(), target));
        }
        caps.push(cap);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn write(
        self,
        hardware: &Hardware,
        cap: &Capability,
        value: &Value,
        started: Instant,
    ) -> Result<(), Failure> {
        let (_, target) = self
            .entries
            .into_iter()
            .find(|(c, _)| c == cap)
            .ok_or_else(unsupported)?;
        let changed = || command_failure(Error::Changed);
        let (api, cmd, selected) = match target {
            Target::Thermal(binding, policy) => {
                let api = binding.validate(true)?;
                let preset = value
                    .as_str()
                    .filter(|name| cap.choices.iter().any(|v| v == name))
                    .ok_or_else(unsupported)?;
                if !graphics::local_console() {
                    return Err(changed());
                }
                return api
                    .submit_thermal(policy, preset, started)
                    .map_err(command_failure);
            }
            Target::ChargeLimit(ac) => {
                let api = hardware.validate(true)?;
                // RSOC has no slot selector. A second interface, including a
                // UPS, or an anonymous pack makes this command ambiguous.
                if !battery::primary().is_some_and(|(pack, _)| pack.id == cap.device)
                    || win32::power().ac != ac
                {
                    return Err(changed());
                }
                (api, Command::ChargeLimit, integer(value)?)
            }
            Target::Power(limit, pack_id) => {
                let api = hardware.validate(true)?;
                if !matches!(battery::enumerate().packs.as_slice(), [pack] if pack.id == pack_id)
                    || (limit.nvidia() && !internal_nvidia())
                    || api.external_gpu() != Ok(false)
                    || win32::power().ac != Some(true)
                {
                    return Err(changed());
                }
                (api, Command::Power(limit), integer(value)?)
            }
        };
        if !graphics::local_console() {
            return Err(changed());
        }
        api.submit(cmd, selected, started).map_err(command_failure)
    }
}

pub(super) fn command_failure(error: Error) -> Failure {
    match error {
        Error::Changed => Failure::new(6, "ASUS setting changed or expired. Preview again"),
        Error::Denied => Failure::new(4, "ASUS device access denied"),
        Error::Rejected => Failure::new(3, "ASUS device rejected the command"),
        _ => Failure::new(
            12,
            "ASUS setting could not be verified. Check the hardware before retrying",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_never_claim_readback_or_rollback() {
        let cap = command(
            "cpu_power_limit",
            "ppt_pl1_spl",
            "ATKACPI",
            Status::Available,
            0,
        );
        assert_eq!(cap.id, "asus.ppt_pl1_spl");
        assert_eq!(cap.persistence, "command");
        assert!(cap.writable && cap.verified);
        assert!(cap.current.is_null() && !cap.readable && !cap.restorable);
        assert!(!command("thermal_profile", "system", "ATKACPI", Status::Blocked, 0).writable);
    }

    #[test]
    fn only_known_pack() {
        assert!(physical_pack("battery-0123456789abcdef"));
        assert!(!physical_pack("battery-total"));
    }

    #[test]
    fn thermal_does_not_need_a_battery_and_turbo_requires_ac() {
        for source in ["ATKACPI", "AsusAtkWmi_WMNB"] {
            for ac in [None, Some(false), Some(true)] {
                let cap = thermal_profile(source, Status::Available, 0, ac, Policy::Rog);
                assert!(crate::core::safety::asus_command(&cap));
                assert_eq!(&cap.choices[..2], ["silent", "balanced"]);
                assert_eq!(cap.choices.contains(&"turbo".to_string()), ac == Some(true));
                assert!(cap.current.is_null() && !cap.readable && !cap.restorable);
            }
        }
    }
}
