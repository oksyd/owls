//! The panel projects observations onto a device inventory. An action reply
//! doesn't enumerate every session control and must not age the inventory.
use std::collections::HashMap;

use crate::core::{Action, Battery, Board, Gpu, Request, Sensor, Snapshot, Status, safety};

/// The IPC service and the display session use different revision domains.
/// Check session controls against the new observation, never a projected row.
/// The owner still checks the original revision before committing.
pub(super) fn stale(request: &Request, old: &Snapshot, new: &Snapshot) -> bool {
    if !request.confirmed {
        return false;
    }
    if let Action::Set { change } | Action::FirmwareGraphics { change } = &request.action {
        let (Ok((before, _)), Ok((after, _))) =
            (safety::validate(old, change), safety::validate(new, change))
        else {
            return true;
        };
        if before.id != after.id
            || before.controller != after.controller
            || before.source != after.source
            || before.condition != after.condition
            || before.current != after.current
            || old.ac_connected != new.ac_connected
        {
            return true;
        }
        let session = super::view::session_control(old, before);
        let next_session = super::view::session_control(new, after);
        if session || next_session {
            return session != next_session;
        }
    }
    request
        .expected_revision
        .is_some_and(|revision| revision != new.revision)
}

#[derive(PartialEq)]
struct Identity {
    // Windows resolves the OS name and version asynchronously.
    vendor: String,
    model: String,
    kind: String,
    board: Board,
    simulated: bool,
}

/// A controller may go away while its machine and the user's draft stay put.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Transition {
    Stable,
    Controller,
    Machine,
}

#[derive(PartialEq, Eq, Hash)]
enum Missing {
    Channel(String, String),
    Gpu(String),
    Battery(String),
    Sensor(String),
}

#[derive(Default)]
pub(super) struct Inventory {
    identity: Option<Identity>,
    local: bool,
    missing_since: HashMap<Missing, u64>,
}

impl Inventory {
    /// Remember the owner even across a disconnect, when there is no live
    /// snapshot. A draft can survive reconnecting to the same device.
    pub fn bind(&mut self, state: &Snapshot) -> Transition {
        let identity = Identity {
            vendor: state.device.vendor.clone(),
            model: state.device.model.clone(),
            kind: state.device.kind.clone(),
            board: state.motherboard.clone(),
            simulated: state.simulated,
        };
        let local = state.service == "local";
        let transition = match self.identity.as_ref() {
            Some(old) if *old != identity => Transition::Machine,
            Some(_) if self.local != local => Transition::Controller,
            _ => Transition::Stable,
        };
        if transition != Transition::Stable {
            self.missing_since.clear();
        }
        self.local = local;
        self.identity = Some(identity);
        transition
    }

    pub fn observe(&mut self, previous: &Snapshot, next: &mut Snapshot, action: &Action) {
        let sample = matches!(action, Action::Status | Action::Probe);
        let now = next.timestamp;
        let mut absent = HashMap::new();
        // A timeout, a cached reply and an unrelated operation cannot
        // corroborate removal. Two distinct completed observations can.
        let mut retain = |key, deferred| {
            if !sample {
                return true;
            }
            if deferred {
                return true;
            }
            if self.missing_since.get(&key).is_some_and(|t| *t != now) {
                return false;
            }
            absent.insert(key, now);
            true
        };

        for (index, cap) in previous.capabilities.iter().enumerate() {
            if matches!(cap.kind.as_str(), "gpu_pending" | "gpu_policy")
                || cap.status == Status::Unsupported
                || next
                    .capabilities
                    .iter()
                    .any(|c| c.kind == cap.kind && c.device == cap.device)
            {
                continue;
            }
            let deferred = next.deferred.contains(&cap.kind.as_str())
                || (next.deferred.contains(&"laptop")
                    && safety::laptop_channel(&cap.kind, Some(&cap.device)));
            if !retain(
                Missing::Channel(cap.kind.clone(), cap.device.clone()),
                deferred,
            ) {
                continue;
            }
            let target = matches!(action, Action::Set { change } | Action::FirmwareGraphics { change }
                if change.kind == cap.kind && change.device.as_ref().is_none_or(|d| *d == cap.device));
            // A machine-only receipt did not query these session interfaces.
            // Always require a fresh preview before a write.
            let row = if !sample
                && !target
                && !deferred
                && (safety::desktop_refresh(cap)
                    || safety::aura(cap)
                    || cap.kind == "trackpoint_scroll")
            {
                cap.clone()
            } else {
                cap.unavailable(if deferred {
                    "Local hardware query timed out"
                } else {
                    ""
                })
            };
            next.capabilities
                .insert(index.min(next.capabilities.len()), row);
        }

        // Keep labels and ordering through a gap. A disconnection is never a
        // zero reading, a stale charge threshold or an active graphics device.
        for (i, gpu) in previous.gpu.iter().enumerate() {
            if !next.gpu.iter().any(|g| g.id == gpu.id)
                && retain(Missing::Gpu(gpu.id.clone()), false)
            {
                next.gpu.insert(
                    i.min(next.gpu.len()),
                    Gpu {
                        id: gpu.id.clone(),
                        model: gpu.model.clone(),
                        vendor: gpu.vendor.clone(),
                        state: "unavailable".into(),
                        ..Gpu::default()
                    },
                );
            }
        }
        for (i, battery) in previous.batteries.iter().enumerate() {
            if !next.batteries.iter().any(|b| b.id == battery.id)
                && retain(Missing::Battery(battery.id.clone()), false)
            {
                next.batteries.insert(
                    i.min(next.batteries.len()),
                    Battery {
                        id: battery.id.clone(),
                        model: battery.model.clone(),
                        status: "unavailable".into(),
                        ..Battery::default()
                    },
                );
            }
        }
        for (i, sensor) in previous.sensors.iter().enumerate() {
            if !next.sensors.iter().any(|s| s.id == sensor.id)
                && retain(Missing::Sensor(sensor.id.clone()), false)
            {
                next.sensors.insert(
                    i.min(next.sensors.len()),
                    Sensor {
                        id: sensor.id.clone(),
                        device: sensor.device.clone(),
                        name: sensor.name.clone(),
                        kind: sensor.kind.clone(),
                        unit: sensor.unit.clone(),
                        source: sensor.source.clone(),
                        status: "unavailable".into(),
                        timestamp: now,
                        ..Sensor::default()
                    },
                );
            }
        }
        if sample {
            self.missing_since = absent;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Capability, Change};
    use serde_json::json;

    fn desktop() -> Snapshot {
        Snapshot {
            timestamp: 1,
            capabilities: vec![Capability {
                id: "display.internal.refresh".into(),
                kind: "display_refresh_rate".into(),
                controller: "Windows".into(),
                source: "ChangeDisplaySettingsExW".into(),
                device: "internal".into(),
                readable: true,
                writable: true,
                verified: true,
                restorable: true,
                status: Status::Available,
                current: json!(60),
                choices: vec!["60".into(), "165".into()],
                ..Default::default()
            }],
            sensors: vec![Sensor {
                id: "cpu".into(),
                value: Some(69.0),
                status: "valid".into(),
                ..Default::default()
            }],
            gpu: vec![Gpu {
                id: "gpu".into(),
                state: "active".into(),
                ..Default::default()
            }],
            batteries: vec![Battery {
                id: "BAT0".into(),
                percent: Some(44.),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn a_receipt_is_not_a_rescan_or_a_new_telemetry_sample() {
        let mut inventory = Inventory::default();
        let mut state = desktop();
        inventory.bind(&state);
        let mut receipt = Snapshot::default();
        inventory.observe(
            &state,
            &mut receipt,
            &Action::ProfileShow {
                name: "quiet".into(),
            },
        );
        assert_eq!(receipt.capabilities, state.capabilities);
        let mut changing = Snapshot::default();
        inventory.observe(
            &state,
            &mut changing,
            &Action::Set {
                change: Change {
                    kind: "display_refresh_rate".into(),
                    device: Some("internal".into()),
                    value: json!(165),
                },
            },
        );
        assert!(!changing.capabilities[0].writable);

        for time in 2..5 {
            let mut timeout = Snapshot {
                timestamp: time,
                deferred: vec!["display_refresh_rate"],
                ..Default::default()
            };
            inventory.observe(&state, &mut timeout, &Action::Status);
            let row = &timeout.capabilities[0];
            assert_eq!(row.status, Status::Unavailable);
            assert!(!row.writable && !row.readable && !row.verified && !row.restorable);
            assert!(row.current.is_null() && row.choices.is_empty());
            if time == 2 {
                assert_eq!(timeout.sensors[0].value, None);
                assert_eq!(timeout.batteries[0].percent, None);
                assert_ne!(timeout.gpu[0].state, "active");
            } else {
                assert!(
                    timeout.sensors.is_empty()
                        && timeout.batteries.is_empty()
                        && timeout.gpu.is_empty()
                );
            }
            state = timeout;
        }
        let mut recovered = desktop();
        inventory.observe(&state, &mut recovered, &Action::Status);
        assert_eq!(recovered, desktop());
    }

    #[test]
    fn only_distinct_observations_confirm_removal_and_replacements_take_effect_at_once() {
        let mut inventory = Inventory::default();
        let mut previous = desktop();
        inventory.bind(&previous);
        for (timestamp, action, count) in [
            (2, Action::Status, 1),
            (2, Action::Status, 1),
            (3, Action::AlertTest, 1),
            (4, Action::Probe, 0),
        ] {
            let mut sample = Snapshot {
                timestamp,
                ..Default::default()
            };
            inventory.observe(&previous, &mut sample, &action);
            assert_eq!(sample.capabilities.len(), count);
            previous = sample;
        }
        let mut replaced = desktop();
        replaced.capabilities[0].source = "new source".into();
        inventory.observe(&desktop(), &mut replaced, &Action::Probe);
        assert_eq!(replaced.capabilities.len(), 1);
        assert_eq!(replaced.capabilities[0].source, "new source");
        assert_eq!(inventory.bind(&replaced), Transition::Stable);
        replaced.device.os = "Windows 11".into();
        replaced.device.kernel = "10.0".into();
        assert_eq!(inventory.bind(&replaced), Transition::Stable);
        replaced.service = "local".into();
        assert_eq!(inventory.bind(&replaced), Transition::Controller);
        replaced.motherboard.model = "different board".into();
        assert_eq!(inventory.bind(&replaced), Transition::Machine);
    }
}
