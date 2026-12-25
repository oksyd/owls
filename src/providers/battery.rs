//! Upgrade the power_supply capabilities in place only for identified
//! ACPI battery hooks. Unknown hardware keeps the generic read-only result.
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::linux::{
        Linux,
        battery::{Channel, Driver, Error, Limits, channels},
    },
};
use serde_json::{Value, json};

const LIMIT: &str = "battery_charge_limit";
const PAIR: &str = "battery_charge_threshold";
const PAUSE: &str = "battery_pause";
const SHARED: &str = "Cannot prove independent battery addressing with identical thresholds";
const CONFLICT: &str = "Charge behaviour is unavailable, unrecognized or set to forced discharge";

pub(crate) struct Control {
    pub(crate) capability: Capability,
    channel: Channel,
}

pub(crate) fn probe(kernel: &Linux, state: &mut Snapshot, enabled: bool) -> Vec<Control> {
    if !state.batteries.iter().any(|b| b.end.is_some()) {
        return Vec::new();
    }
    let Some(bank) = channels(kernel) else {
        return Vec::new();
    };
    // A hotplug or a concurrent threshold change between power_supply and
    // driver discovery invalidates the whole snapshot for control purposes.
    if bank.len() != state.batteries.len()
        || bank.iter().any(|channel| {
            !state.batteries.iter().any(|b| {
                b.id == channel.slot()
                    && b.model == channel.model()
                    && b.start == channel.limits().start
                    && b.end == Some(channel.limits().end)
            })
        })
    {
        return Vec::new();
    }
    let mut controls = Vec::new();
    for channel in &bank {
        let limits = channel.limits();
        let (driver, condition) = match channel.driver {
            Driver::ThinkPad => (
                "thinkpad_acpi",
                "Start 0–99%, end 1–100%, start must be below end",
            ),
            Driver::Asus => (
                "asus-wmi",
                "Single battery. Readback uses the driver cache. Firmware telemetry unavailable.",
            ),
        };
        if !state.controllers.iter().any(|name| name == driver) {
            state.controllers.push(driver.into());
        }
        let behaviour = channel.behaviour();
        let independent = channel.distinct(limits);
        let conflict = behaviour.is_some_and(|m| m.paused.is_none());
        if let Some(mode) = behaviour {
            let (status, reason) = if conflict {
                (Status::Conflict, CONFLICT)
            } else if !independent {
                (Status::ReadOnly, SHARED)
            } else if !mode.switchable {
                (
                    Status::ReadOnly,
                    "The driver does not advertise inhibit-charge",
                )
            } else if !enabled {
                (Status::ReadOnly, "Battery control disabled")
            } else if !mode.writable() {
                (
                    Status::PermissionDenied,
                    "Battery charge behaviour access denied",
                )
            } else {
                (
                    Status::Available,
                    "Pause charging on AC power. Resume returns to automatic charging with the existing thresholds",
                )
            };
            let capability = Capability {
                id: format!("{}.{PAUSE}.{:016x}", channel.slot(), channel.generation()),
                device: channel.slot().into(),
                controller: driver.into(),
                source: "power_supply".into(),
                kind: PAUSE.into(),
                status,
                current: json!(mode.paused),
                readable: !conflict,
                verified: !conflict && independent,
                writable: status == Status::Available,
                restorable: status == Status::Available,
                persistence: "runtime".into(),
                condition: reason.into(),
                updated_at: state.timestamp,
                ..Default::default()
            };
            if capability.writable {
                controls.push(Control {
                    capability: capability.clone(),
                    channel: channel.clone(),
                });
            }
            state.capabilities.push(capability);
        }
        for kind in [LIMIT, PAIR] {
            let pair = kind == PAIR;
            if pair && limits.start.is_none() {
                continue;
            }
            let mut candidates = state
                .capabilities
                .iter_mut()
                .filter(|c| c.device == channel.slot() && c.kind == kind);
            let Some(cap) = candidates.next() else {
                continue;
            };
            let current = if pair {
                json!([limits.start, limits.end])
            } else {
                json!(limits.end)
            };
            if candidates.next().is_some()
                || cap.source != "power_supply"
                || cap.current != current
                || !cap.readable
                || cap.status != Status::ReadOnly
                || cap.writable
            {
                continue;
            }
            cap.controller = driver.into();
            cap.persistence = match channel.driver {
                Driver::ThinkPad => "unknown",
                Driver::Asus => "runtime",
            }
            .into();
            if conflict {
                cap.status = Status::Conflict;
                cap.condition = CONFLICT.into();
                continue;
            }
            if !independent {
                cap.condition = SHARED.into();
                continue;
            }
            cap.id = format!("{}.{kind}.{:016x}", channel.slot(), channel.generation());
            cap.condition = condition.into();
            cap.min = Some(if pair {
                0
            } else {
                i64::from(limits.start.unwrap_or(0)) + 1
            });
            cap.max = Some(100);
            cap.step = Some(1);
            cap.verified = true;
            if enabled {
                if !channel.permitted(pair) {
                    cap.status = Status::PermissionDenied;
                    continue;
                }
                cap.status = Status::Available;
                cap.writable = true;
                cap.restorable = true;
                controls.push(Control {
                    capability: cap.clone(),
                    channel: channel.clone(),
                });
            }
        }
    }
    controls
}

impl Control {
    pub(crate) fn identity(&self, kernel: &Linux) -> Result<String, Failure> {
        self.channel
            .identity(kernel)
            .ok_or_else(|| Failure::new(6, "Battery identity or charging configuration changed"))
    }

    pub(crate) fn write(&self, kernel: &Linux, value: &Value) -> Result<(), Failure> {
        let cap = &self.capability;
        if cap.status != Status::Available || !cap.writable || !cap.readable || !cap.verified {
            return Err(Failure::new(4, "Battery control disabled"));
        }
        if cap.kind == PAUSE {
            let paused = value
                .as_bool()
                .ok_or_else(|| Failure::new(2, "Expected a charge pause flag"))?;
            return self.channel.pause(kernel, paused).map_err(|err| match err {
                Error::Invalid => Failure::new(2, "Invalid battery charge behaviour"),
                Error::Denied => Failure::new(4, "Battery charge behaviour access denied"),
                Error::Changed => Failure::new(6, "Battery or charge behaviour changed"),
                Error::Write => Failure::new(8, "Battery driver rejected the charge behaviour"),
                Error::Unverified | Error::Partial => {
                    Failure::new(12, "Battery charge behaviour readback mismatch")
                }
            });
        }
        let invalid = || Failure::new(2, "Invalid battery charge threshold");
        let percent = |v: &Value| {
            v.as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .ok_or_else(invalid)
        };
        let desired = match cap.kind.as_str() {
            LIMIT => Limits {
                end: percent(value)?,
                ..self.channel.limits()
            },
            PAIR => {
                let pair = value
                    .as_array()
                    .filter(|a| a.len() == 2)
                    .ok_or_else(invalid)?;
                Limits {
                    start: Some(percent(&pair[0])?),
                    end: percent(&pair[1])?,
                }
            }
            _ => return Err(invalid()),
        };
        self.channel
            .apply(kernel, desired)
            .map_err(|err| match err {
                Error::Invalid => invalid(),
                Error::Denied => Failure::new(4, "Battery threshold access denied"),
                Error::Changed => Failure::new(6, "Battery, addressing or thresholds changed"),
                Error::Write => Failure::new(8, "Battery driver rejected the threshold"),
                Error::Unverified => Failure::new(12, "Battery threshold readback mismatch"),
                Error::Partial => Failure::new(
                    10,
                    "Partial threshold change. Could not safely restore the original values",
                ),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{core::Provider, hal::linux::battery::tests::Tree, providers::generic::Generic};
    use std::{fs, os::unix::fs::PermissionsExt};

    fn capability(provider: &mut Generic, slot: &str, kind: &str) -> Capability {
        let state = provider.probe().unwrap();
        assert!(!json!(&state).to_string().contains("private-"));
        let mut matches = state
            .capabilities
            .into_iter()
            .filter(|c| c.device == slot && c.kind == kind);
        let cap = matches.next().unwrap();
        assert!(matches.next().is_none());
        cap
    }

    #[test]
    fn recovery_key_survives_threshold_changes_and_recreated_sysfs_but_not_pack_replacement() {
        let tree = Tree::new(Driver::ThinkPad);
        let dir = tree.add("BAT0", Some(40), 80);
        fs::write(dir.join("charge_behaviour"), "[auto] inhibit-charge").unwrap();
        let mut service = Generic::from_kernel(tree.kernel(), true);
        let cap = capability(&mut service, "BAT0", PAIR);
        let key = service.battery_identity(&cap).unwrap();
        assert_eq!(key.len(), 64);
        assert!(key.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(!json!(service.probe().unwrap()).to_string().contains(&key));
        let pause = capability(&mut service, "BAT0", PAUSE);
        assert_eq!(key, service.battery_identity(&pause).unwrap());
        let cap = capability(&mut service, "BAT0", PAIR);
        service.write(&cap, &json!([99, 100])).unwrap();
        assert!(service.battery_identity(&cap).is_err());
        let full = capability(&mut service, "BAT0", PAIR);
        assert_eq!(key, service.battery_identity(&full).unwrap());

        let restarted = Tree::new(Driver::ThinkPad);
        let fresh = restarted.add("BAT0", Some(99), 100);
        fs::write(fresh.join("charge_behaviour"), "[auto] inhibit-charge").unwrap();
        let mut service = Generic::from_kernel(restarted.kernel(), true);
        let after = capability(&mut service, "BAT0", PAIR);
        assert_ne!(after.id, full.id);
        assert_eq!(key, service.battery_identity(&after).unwrap());
        service.write(&after, &json!([40, 80])).unwrap();
        let original = capability(&mut service, "BAT0", PAIR);
        assert_eq!(original.current, json!([40, 80]));
        fs::write(fresh.join("serial_number"), "private-replacement").unwrap();
        assert!(service.battery_identity(&original).is_err());
        let replacement = capability(&mut service, "BAT0", PAIR);
        assert_ne!(key, service.battery_identity(&replacement).unwrap());
    }

    #[test]
    fn active_forced_discharge_or_unknown_behaviour_blocks_all_writes() {
        let tree = Tree::new(Driver::ThinkPad);
        let dir = tree.add("BAT0", Some(45), 85);
        let attr = dir.join("charge_behaviour");
        let mut service = Generic::from_kernel(tree.kernel(), true);
        assert!(
            !service
                .probe()
                .unwrap()
                .capabilities
                .iter()
                .any(|c| c.kind == PAUSE)
        );
        for unsafe_mode in [
            "auto inhibit-charge [force-discharge]",
            "[auto] [inhibit-charge]",
            "auto inhibit-charge",
            "[auto] inhibit-charge-awake",
            "auto [unknown]",
            "",
        ] {
            fs::write(&attr, unsafe_mode).unwrap();
            for kind in [PAUSE, PAIR, LIMIT] {
                let cap = capability(&mut service, "BAT0", kind);
                assert_eq!(cap.status, Status::Conflict);
                assert!(!cap.verified && !cap.writable && !cap.condition.is_empty());
                if kind == PAUSE {
                    assert!(cap.current.is_null());
                }
                assert!(service.write(&cap, &json!(false)).is_err());
            }
            assert_eq!(fs::read_to_string(&attr).unwrap(), unsafe_mode);
        }
        fs::write(&attr, "[auto] force-discharge").unwrap();
        let auto = capability(&mut service, "BAT0", PAUSE);
        assert_eq!(auto.status, Status::ReadOnly);
        assert_eq!(auto.current, false);
        assert!(capability(&mut service, "BAT0", PAIR).writable);
    }

    #[test]
    fn pause_checks_permissions_current_mode_and_attribute_generation() {
        let tree = Tree::new(Driver::ThinkPad);
        let dir = tree.add("BAT0", Some(40), 80);
        tree.ac(true);
        let attr = dir.join("charge_behaviour");
        fs::write(&attr, "[auto] inhibit-charge").unwrap();
        let mut reader = Generic::from_kernel(tree.kernel(), false);
        assert_eq!(
            capability(&mut reader, "BAT0", PAUSE).status,
            Status::ReadOnly
        );
        let mut service = Generic::from_kernel(tree.kernel(), true);
        let auto = capability(&mut service, "BAT0", PAUSE);
        assert!(auto.writable && auto.verified && auto.restorable);
        assert_eq!(auto.current, false);
        for bad in [json!("inhibit-charge"), json!("force-discharge"), json!(1)] {
            assert_eq!(service.write(&auto, &bad).unwrap_err().code, 2);
        }
        fs::write(&attr, "auto [inhibit-charge]").unwrap();
        assert_eq!(service.write(&auto, &json!(true)).unwrap_err().code, 6);
        let paused = capability(&mut service, "BAT0", PAUSE);
        assert_eq!(paused.current, true);
        assert_eq!(paused.id, auto.id);
        fs::rename(&attr, dir.join("old")).unwrap();
        fs::write(&attr, "auto [inhibit-charge]").unwrap();
        assert_eq!(service.write(&paused, &json!(false)).unwrap_err().code, 6);
        fs::set_permissions(&attr, fs::Permissions::from_mode(0o444)).unwrap();
        let denied = capability(&mut service, "BAT0", PAUSE);
        assert_eq!(denied.status, Status::PermissionDenied);
        assert_eq!(denied.current, true);
        assert_eq!(fs::read_to_string(&attr).unwrap(), "auto [inhibit-charge]");
    }

    #[test]
    fn thinkpad_updates_a_pair_in_either_direction_and_enforces_integer_bounds() {
        let tree = Tree::new(Driver::ThinkPad);
        tree.add("BAT0", Some(40), 80);
        let mut service = Generic::from_kernel(tree.kernel(), true);
        let cap = capability(&mut service, "BAT0", PAIR);
        assert!(cap.verified && cap.writable && cap.restorable);
        assert_eq!(cap.controller, "thinkpad_acpi");
        assert_eq!(cap.current, json!([40, 80]));
        assert_eq!((cap.min, cap.max, cap.step), (Some(0), Some(100), Some(1)));
        for bad in [
            json!(80),
            json!([0, 0]),
            json!([70, 70]),
            json!([60, 40]),
            json!([30, 101]),
            json!([-1, 80]),
            json!(["10", 90]),
            json!([30.1, 90]),
            json!([10, 20, 30]),
        ] {
            assert_eq!(service.write(&cap, &bad).unwrap_err().code, 2);
        }
        service.write(&cap, &json!([85, 95])).unwrap();
        let raised = capability(&mut service, "BAT0", PAIR);
        assert_eq!(raised.current, json!([85, 95]));
        assert_eq!(raised.id, cap.id);
        service.write(&raised, &json!([20, 50])).unwrap();
        let limit = capability(&mut service, "BAT0", LIMIT);
        assert_eq!(limit.min, Some(21));
        assert_eq!(limit.current, 50);
        assert_eq!(service.write(&limit, &json!(20)).unwrap_err().code, 2);
        service.write(&limit, &json!(100)).unwrap();
        assert_eq!(
            capability(&mut service, "BAT0", PAIR).current,
            json!([20, 100])
        );
    }

    #[test]
    fn shared_thresholds_never_establish_independent_addressing() {
        let tree = Tree::new(Driver::ThinkPad);
        let dir = tree.add("BAT0", Some(40), 80);
        fs::write(dir.join("charge_behaviour"), "[auto] inhibit-charge").unwrap();
        let peer = tree.add("BAT1", Some(40), 80);
        let mut service = Generic::from_kernel(tree.kernel(), true);
        let shared = capability(&mut service, "BAT0", PAIR);
        assert_eq!(shared.status, Status::ReadOnly);
        assert!(!shared.writable && !shared.verified);
        assert!(shared.condition.contains("independent"));
        let pause = capability(&mut service, "BAT0", PAUSE);
        assert_eq!(pause.status, Status::ReadOnly);
        assert!(!pause.verified && !pause.writable);
        fs::write(peer.join("charge_control_end_threshold"), "75\n").unwrap();
        assert!(capability(&mut service, "BAT0", PAUSE).writable);
        let cap = capability(&mut service, "BAT1", PAIR);
        assert_eq!(service.write(&cap, &json!([40, 80])).unwrap_err().code, 6);
        service.write(&cap, &json!([55, 85])).unwrap();
        assert_eq!(
            capability(&mut service, "BAT1", PAIR).current,
            json!([55, 85])
        );
        assert_eq!(
            capability(&mut service, "BAT0", PAIR).current,
            json!([40, 80])
        );
        let cap = capability(&mut service, "BAT0", LIMIT);
        fs::write(peer.join("present"), "0").unwrap();
        assert_eq!(service.write(&cap, &json!(90)).unwrap_err().code, 6);
        assert_eq!(capability(&mut service, "BAT0", LIMIT).current, 80);
    }

    #[test]
    fn opt_in_permissions_and_pack_replacement_are_checked_independently() {
        let tree = Tree::new(Driver::ThinkPad);
        let dir = tree.add("BAT0", Some(35), 70);
        let mut reader = Generic::from_kernel(tree.kernel(), false);
        let read_only = capability(&mut reader, "BAT0", LIMIT);
        assert_eq!(read_only.status, Status::ReadOnly);
        assert_eq!(reader.write(&read_only, &json!(80)).unwrap_err().code, 4);
        let mut service = Generic::from_kernel(tree.kernel(), true);
        let old = capability(&mut service, "BAT0", LIMIT);
        fs::write(dir.join("serial_number"), "private-replacement").unwrap();
        assert_eq!(service.write(&old, &json!(80)).unwrap_err().code, 6);
        let fresh = capability(&mut service, "BAT0", LIMIT);
        assert_ne!(fresh.id, old.id);
        assert_eq!(service.write(&old, &json!(80)).unwrap_err().code, 6);
        let end = dir.join("charge_control_end_threshold");
        fs::write(&end, "75\n").unwrap();
        assert_eq!(service.write(&fresh, &json!(80)).unwrap_err().code, 6);
        fs::set_permissions(&end, fs::Permissions::from_mode(0o444)).unwrap();
        for kind in [LIMIT, PAIR] {
            let cap = capability(&mut service, "BAT0", kind);
            assert_eq!(cap.status, Status::PermissionDenied);
            assert!(!cap.writable);
        }
        assert_eq!(fs::read_to_string(&end).unwrap(), "75\n");
    }

    #[test]
    fn temporary_charge_rechecks_ac_after_the_probe() {
        let tree = Tree::new(Driver::Asus);
        tree.ac(true);
        let dir = tree.add("BATT", None, 80);
        let mut provider = Generic::from_kernel(tree.kernel(), true);
        let cap = capability(&mut provider, "BATT", LIMIT);
        tree.ac(false);
        assert_eq!(provider.begin_full(&cap, &json!(100)).unwrap_err().code, 6);
        assert_eq!(
            fs::read_to_string(dir.join("charge_control_end_threshold"))
                .unwrap()
                .trim(),
            "80"
        );
        tree.ac(true);
        assert_eq!(provider.begin_full(&cap, &json!(90)).unwrap_err().code, 2);
        provider.begin_full(&cap, &json!(100)).unwrap();
        let cap = capability(&mut provider, "BATT", LIMIT);
        tree.ac(false);
        provider.write(&cap, &json!(80)).unwrap();
    }

    #[test]
    fn asus_only_exposes_a_single_cached_end_limit() {
        let tree = Tree::new(Driver::Asus);
        let dir = tree.add("BATT", None, 100);
        fs::write(dir.join("charge_behaviour"), "[auto] inhibit-charge").unwrap();
        let mut service = Generic::from_kernel(tree.kernel(), true);
        let cap = capability(&mut service, "BATT", LIMIT);
        assert_eq!(cap.controller, "asus-wmi");
        assert!(cap.condition.contains("driver cache"));
        assert_eq!(service.battery_identity(&cap).unwrap().len(), 64);
        assert_eq!((cap.min, cap.max, cap.step), (Some(1), Some(100), Some(1)));
        assert_eq!(service.write(&cap, &json!(0)).unwrap_err().code, 2);
        assert_eq!(service.write(&cap, &json!([40, 80])).unwrap_err().code, 2);
        service.write(&cap, &json!(80)).unwrap();
        let state = service.probe().unwrap();
        assert_eq!(state.batteries[0].end, Some(80));
        assert!(
            !state
                .capabilities
                .iter()
                .any(|c| c.kind == PAIR || c.kind == PAUSE)
        );
        tree.add("BAT1", None, 90);
        assert_eq!(
            capability(&mut service, "BATT", LIMIT).status,
            Status::ReadOnly
        );
    }
}
