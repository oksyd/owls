//! ThinkPad power management. Only an identified, single system battery
//! can be mapped unambiguously to the primary Lenovo firmware channel.
use super::{firmware, graphics};
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::win32::{
        self, battery, devices,
        lenovo::charge::{Error, Port},
    },
};
use serde_json::{Value, json};
use std::time::Instant;

const DRIVER: &str = "Lenovo PM Device";
const SLOT: &str = "BAT0";
const PAIR: &str = "battery_charge_threshold";
const LIMIT: &str = "battery_charge_limit";

pub(super) struct Binding {
    machine: [String; 3],
    driver: String,
    version: String,
}

impl Binding {
    pub(super) fn detect(state: &Snapshot) -> Option<Self> {
        if !firmware::thinkpad(state) {
            return None;
        }
        let mut drivers = state
            .capabilities
            .iter()
            .filter(|c| c.kind == "system_driver" && c.controller.eq_ignore_ascii_case(DRIVER));
        let driver = drivers.next()?;
        let version = driver.current.as_str()?;
        if !driver.verified || !driver.readable || version.is_empty() || drivers.next().is_some() {
            return None;
        }
        Some(Self {
            machine: [
                state.device.model.clone(),
                state.motherboard.model.clone(),
                state.motherboard.bios.clone(),
            ],
            driver: driver.device.clone(),
            version: version.into(),
        })
    }

    pub(super) fn check(&self) -> Result<(), Failure> {
        let id = win32::identity();
        let machine = [id.model, id.board_model, id.bios].map(Option::unwrap_or_default);
        let devices = devices::management();
        let mut matches = devices
            .iter()
            .filter(|d| d.name.eq_ignore_ascii_case(DRIVER));
        let live = matches.next().ok_or_else(graphics::unsupported)?;
        if machine != self.machine
            || matches.next().is_some()
            || live.state != devices::State::Started
            || self.driver != format!("driver-{}", live.key)
            || self.version != live.version
        {
            return Err(Failure::new(
                6,
                "ThinkPad or power driver changed. Probe again",
            ));
        }
        Ok(())
    }
}

pub(super) struct Control {
    binding: Binding,
    identity: String,
    previous: [u8; 2],
    caps: [Capability; 2],
}

pub(super) fn publish(state: &mut Snapshot, allow: bool) -> Option<Control> {
    let binding = Binding::detect(state)?;
    let [pack] = state.batteries.as_mut_slice() else {
        return None;
    };
    let (live, identity) = battery::primary()?;
    if live.id != pack.id || live.model != pack.model {
        return None;
    }
    let (port, writable) = match Port::open(allow) {
        Ok(port) => (port, allow),
        Err(_) if allow => (Port::open(false).ok()?, false),
        Err(_) => return None,
    };
    let previous = port.read().ok()?;
    let [start, end] = previous;
    let generation = pack.id.strip_prefix("battery-")?.to_owned();
    for sensor in state.sensors.iter_mut().filter(|s| s.device == pack.id) {
        sensor.device = SLOT.into();
        sensor.name = format!("{SLOT} {}", sensor.kind);
    }
    pack.id = SLOT.into();
    pack.start = Some(start);
    pack.end = Some(end);
    let caps = [PAIR, LIMIT].map(|kind| Capability {
        id: format!("{SLOT}.{kind}.{generation}"),
        device: SLOT.into(),
        controller: DRIVER.into(),
        source: "IBMPMDRV".into(),
        kind: kind.into(),
        current: if kind == PAIR {
            json!(previous)
        } else {
            json!(end)
        },
        readable: true,
        verified: true,
        writable,
        restorable: writable,
        status: if writable {
            Status::Available
        } else if allow {
            Status::PermissionDenied
        } else {
            Status::ReadOnly
        },
        min: Some(if kind == PAIR {
            0
        } else {
            i64::from(start) + 1
        }),
        max: Some(100),
        step: Some(1),
        unit: "%".into(),
        condition: "Start 0–99%, end 1–100%, start must be below end".into(),
        persistence: "unknown".into(),
        updated_at: state.timestamp,
        ..Default::default()
    });
    state.capabilities.extend_from_slice(&caps);
    writable.then_some(Control {
        binding,
        identity,
        previous,
        caps,
    })
}

fn error(reason: Error) -> Failure {
    match reason {
        Error::Invalid => Failure::new(2, "Invalid battery charge threshold"),
        Error::Unavailable => Failure::new(4, "Battery threshold access denied"),
        Error::Changed => Failure::new(6, "Battery, addressing or thresholds changed"),
        Error::Rejected => Failure::new(8, "Battery driver rejected the threshold"),
        Error::Uncertain => Failure::new(12, "Battery threshold readback mismatch"),
        Error::Partial => Failure::new(
            10,
            "Partial threshold change. Could not safely restore the original values",
        ),
    }
}

fn target(kind: &str, value: &Value, start: u8) -> Result<[u8; 2], Failure> {
    let invalid = |_| error(Error::Invalid);
    match kind {
        PAIR => serde_json::from_value(value.clone()).map_err(invalid),
        LIMIT => Ok([
            start,
            serde_json::from_value(value.clone()).map_err(invalid)?,
        ]),
        _ => Err(graphics::unsupported()),
    }
}

impl Control {
    fn same_pack(&self) -> bool {
        battery::primary().is_some_and(|(_, identity)| identity == self.identity)
    }

    pub(super) fn battery_identity(&self, cap: &Capability) -> Result<String, Failure> {
        if cap != &self.caps[0] {
            return Err(graphics::unsupported());
        }
        self.binding.check()?;
        if !self.same_pack() || Port::open(true).and_then(|port| port.read()) != Ok(self.previous) {
            return Err(error(Error::Changed));
        }
        Ok(self.identity.clone())
    }

    pub(super) fn write(self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        if !self.caps.contains(cap) {
            return Err(graphics::unsupported());
        }
        let desired = target(&cap.kind, value, self.previous[0])?;
        let started = Instant::now();
        self.binding.check()?;
        Port::open(true)
            .and_then(|port| port.apply(self.previous, desired, started, || self.same_pack()))
            .map_err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_preserves_start_and_pair_requires_exactly_two_bytes() {
        assert_eq!(target(LIMIT, &json!(90), 55).unwrap(), [55, 90]);
        assert_eq!(target(PAIR, &json!([99, 100]), 55).unwrap(), [99, 100]);
        for value in [
            json!(1),
            json!([1, 2, 3]),
            json!([1.1, 2]),
            json!([-1, 1]),
            json!([1, 256]),
        ] {
            assert!(target(PAIR, &value, 55).is_err());
        }
    }

    #[test]
    fn requires_unambiguous_verified_pm_driver_on_a_thinkpad() {
        let mut state = Snapshot::default();
        state.device.kind = "laptop".into();
        state.device.vendor = "LENOVO".into();
        state.motherboard.vendor = "LENOVO".into();
        state.motherboard.bios = "1.0".into();
        state.motherboard.model = "SAMPLE".into();
        let driver = Capability {
            controller: DRIVER.into(),
            kind: "system_driver".into(),
            verified: true,
            readable: true,
            current: json!("1.0"),
            device: "driver-test".into(),
            ..Default::default()
        };
        state.capabilities.push(driver.clone());
        assert!(Binding::detect(&state).is_none());
        state.device.model = "ThinkPad T14".into();
        assert!(Binding::detect(&state).is_some());
        state.capabilities.push(driver);
        assert!(Binding::detect(&state).is_none());
        state.capabilities.pop();
        state.capabilities[0].verified = false;
        assert!(Binding::detect(&state).is_none());
    }
}
