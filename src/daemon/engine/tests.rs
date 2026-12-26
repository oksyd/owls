mod rules;

use super::*;
use crate::core::Capability;
use crate::providers::mock::Mock;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn set(kind: &str, value: Value) -> Request {
    Request::new(Action::Set {
        change: Change {
            kind: kind.into(),
            device: None,
            value,
        },
    })
}
fn engine() -> Engine {
    Engine::new(
        Box::new(Mock::new("rog").unwrap()),
        None,
        Ok(Config::default()),
    )
}
fn snapshot(engine: &mut Engine) -> Snapshot {
    engine
        .handle(Request::new(Action::Status))
        .snapshot
        .unwrap()
}

#[test]
fn stale_previews_and_firmware_confirmation() {
    let mut service = engine();
    let mut req = set("firmware", json!("enabled"));
    req.confirmed = true;
    assert_eq!(service.handle(req.clone()).code, 11);
    req.dry_run = true;
    let preview = service.handle(req.clone());
    req.expected_revision = Some(preview.snapshot.unwrap().revision);
    req.dry_run = false;
    assert!(
        service
            .handle(set("performance_profile", json!("quiet")))
            .success
    );
    assert_eq!(service.handle(req.clone()).code, 6);
    req.expected_revision = Some(snapshot(&mut service).revision);
    let pending = service.handle(req);
    assert_eq!(pending.code, 7);
    assert_eq!(pending.outcome(), Outcome::PendingReboot);
    assert_eq!(pending.data[0]["actual"]["pending"], "enabled");
    assert_eq!(pending.data[0]["actual"]["current"], "disabled");
}

#[test]
fn reject_disabling_the_display_and_unknown_fan_channels() {
    let mut service = engine();
    let mut switch = set("gpu_switch", json!("discrete"));
    assert_eq!(service.handle(switch.clone()).code, 11);
    switch.confirmed = true;
    assert!(service.handle(switch).success);
    let mut eco = set("gpu_switch", json!("eco"));
    eco.confirmed = true;
    assert_eq!(service.handle(eco).code, 6);
    assert_eq!(service.handle(set("fan_curve", json!("silent"))).code, 2);
    assert_eq!(service.handle(set("pump_control", json!(0))).code, 3);
}

struct Unresponsive {
    inner: Mock,
    probes: Arc<AtomicUsize>,
    writes: Arc<AtomicUsize>,
}

impl Provider for Unresponsive {
    fn probe(&mut self) -> Result<Snapshot> {
        self.probes.fetch_add(1, Ordering::Relaxed);
        self.inner.probe()
    }
    fn write(&mut self, _: &Capability, _: &Value) -> Result<()> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        // Simulate a driver claiming success without applying the value.
        Ok(())
    }
}

#[test]
fn initial_probe_cached_queries_and_readback_mismatch() {
    let reads = Arc::new(AtomicUsize::new(0));
    let writes = Arc::new(AtomicUsize::new(0));
    let provider = Unresponsive {
        inner: Mock::new("desktop").unwrap(),
        probes: reads.clone(),
        writes: writes.clone(),
    };
    let mut service = Engine::new(Box::new(provider), None, Ok(Config::default()));
    for _ in 0..4 {
        snapshot(&mut service);
    }
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    let mut req = set("performance_profile", json!("quiet"));
    req.dry_run = true;
    assert!(service.handle(req.clone()).success);
    assert!(
        service
            .handle(set("performance_profile", json!("balanced")))
            .success
    );
    assert_eq!(writes.load(Ordering::Relaxed), 0);
    req.dry_run = false;
    let r = service.handle(req);
    assert_eq!(r.code, 12);
    assert_eq!(r.data[0]["actual"], "balanced");
    assert_eq!(writes.load(Ordering::Relaxed), 1);
}

#[test]
fn rule_fires_once_and_an_external_change_pauses_automation() {
    let mut service = engine();
    service.config = Config::parse(
        r#"
        version=1
        [automation]
        enabled=true
        debounce_ms=0
        [[rules]]
        name="Plugged in"
        event="ac_connected"
        profile="gaming"
    "#,
    )
    .unwrap();
    let initial = snapshot(&mut service);
    assert_eq!(initial.profile, None);
    service.tick();
    let applied = snapshot(&mut service);
    assert_eq!(applied.profile.as_deref(), Some("gaming"));
    service.tick();
    assert_eq!(snapshot(&mut service).history, applied.history);
    service.provider = Box::new(Mock::new("rog").unwrap());
    let state = service
        .handle(Request::new(Action::Probe))
        .snapshot
        .unwrap();
    assert!(state.automation.paused);
    assert_eq!(state.profile, None);
    assert!(state.alerts.iter().any(|s| s.contains("externally")));
    service.tick();
    assert_eq!(snapshot(&mut service).profile, None);
}

#[test]
fn import_checks_the_whole_profile_before_applying_any_change() {
    let mut service = engine();
    let bad = r#"
        version=1
        name="work"
        [performance]
        mode="quiet"
        [battery]
        charge_limit=105
    "#;
    let preview = service.handle(Request::new(Action::ProfileImport { toml: bad.into() }));
    assert_eq!(preview.code, 2);
    assert!(!snapshot(&mut service).profiles.contains(&"work".to_owned()));
    assert!(snapshot(&mut service).history.is_empty());
}

#[test]
fn native_firmware_requires_an_approved_keyboard_key_and_reports_pending_only() {
    struct KeyboardFirmware {
        pending: bool,
        writes: Arc<AtomicUsize>,
    }
    impl Provider for KeyboardFirmware {
        fn probe(&mut self) -> Result<Snapshot> {
            let cap = Capability {
                id: "think-lmi.FnCtrlKeySwap".into(),
                kind: "firmware".into(),
                device: "FnCtrlKeySwap".into(),
                source: "firmware-attributes".into(),
                controller: "think-lmi".into(),
                status: crate::core::Status::Available,
                choices: vec!["Enable".into(), "Disable".into()],
                readable: true,
                writable: true,
                verified: true,
                reboot: true,
                // Emulate firmware that exposes the staged setting immediately.
                current: json!(if self.pending { "Enable" } else { "Disable" }),
                ..Default::default()
            };
            let mut forbidden = cap.clone();
            forbidden.device = "SecureBoot".into();
            forbidden.id = "think-lmi.SecureBoot".into();
            let pending = Capability {
                id: "think-lmi.pending_reboot".into(),
                kind: "firmware_pending_reboot".into(),
                controller: "think-lmi".into(),
                current: json!(self.pending),
                readable: true,
                ..Default::default()
            };
            Ok(Snapshot {
                capabilities: vec![cap, forbidden, pending],
                ..Default::default()
            })
        }
        fn write(&mut self, cap: &Capability, value: &Value) -> Result<()> {
            assert_eq!(cap.device, "FnCtrlKeySwap");
            assert_eq!(value, "Enable");
            self.writes.fetch_add(1, Ordering::Relaxed);
            self.pending = true;
            Ok(())
        }
    }
    let writes = Arc::new(AtomicUsize::new(0));
    let provider = KeyboardFirmware {
        pending: false,
        writes: writes.clone(),
    };
    let temp = tempfile::tempdir().unwrap();
    let mut service = Engine::new(
        Box::new(provider),
        Some(temp.path().join("config.toml")),
        Ok(Config::default()),
    );
    let make = |key: &str| {
        Request::new(Action::Set {
            change: Change {
                kind: "firmware".into(),
                device: Some(key.into()),
                value: json!("Enable"),
            },
        })
    };
    assert_eq!(service.handle(make("SecureBoot")).code, 3);
    let mut request = make("FnCtrlKeySwap");
    request.confirmed = true;
    assert_eq!(service.handle(request.clone()).code, 11);
    request.dry_run = true;
    let preview = service.handle(request.clone());
    assert_eq!(preview.data[0]["reboot"], true);
    assert_eq!(writes.load(Ordering::Relaxed), 0);
    request.expected_revision = Some(preview.snapshot.unwrap().revision);
    request.dry_run = false;
    let result = service.handle(request);
    assert_eq!(writes.load(Ordering::Relaxed), 1);
    assert_eq!(result.code, 7);
    assert_eq!(result.data[0]["actual"], "Disable");
    assert_eq!(result.data[0]["status"], "pending_reboot");
    drop(service);
    let config = temp.path().join("config.toml");
    let path = config.with_added_extension("bios-pending.json");
    let restart = || {
        Engine::new(
            Box::new(KeyboardFirmware {
                pending: false,
                writes: writes.clone(),
            }),
            Some(config.clone()),
            Ok(Config::default()),
        )
    };
    let mut service = restart();
    let pending = snapshot(&mut service);
    let cap = &pending.capabilities[0];
    assert!(!cap.writable);
    assert_eq!(cap.current, json!({"current":"Disable","pending":"Enable"}));
    assert_ne!(service.handle(make("FnCtrlKeySwap")).code, 0);
    let record = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, record.replace("test-boot", "previous")).unwrap();
    let mut service = restart();
    let after_boot = snapshot(&mut service);
    assert!(
        after_boot
            .alerts
            .iter()
            .any(|a| a.contains("did not match"))
    );
    assert!(after_boot.capabilities[0].writable);
    assert_eq!(writes.load(Ordering::Relaxed), 1);
    assert!(!path.exists());

    // Verify a successful reboot as well as a mismatch. Neither path may
    // issue the command again after a service restart.
    let mut saved: Value = serde_json::from_str(&record).unwrap();
    saved["boot"] = json!("previous");
    saved["previous"] = json!("Enable");
    saved["target"] = json!("Disable");
    std::fs::write(&path, saved.to_string()).unwrap();
    let verified = snapshot(&mut restart());
    assert!(
        verified
            .history
            .iter()
            .any(|h| h.contains("verified after restart"))
    );
    assert!(!path.exists());
    saved["key"] = json!("SecureBoot");
    std::fs::write(&path, saved.to_string()).unwrap();
    let blocked = snapshot(&mut restart());
    assert!(!blocked.capabilities[0].writable);
    assert!(path.exists());
    assert_eq!(writes.load(Ordering::Relaxed), 1);
}

#[test]
fn native_battery_automation_and_overlapping_slot_writes_are_blocked() {
    let mut service = engine();
    let state = snapshot(&mut service);
    let op = safety::prepare(
        &state,
        &Change {
            kind: "battery_charge_limit".into(),
            device: Some("BAT0".into()),
            value: json!(65),
        },
    )
    .unwrap();
    service.state.simulated = false;
    assert_eq!(
        service
            .apply(vec![op.clone()], None, false, false, true)
            .code,
        6
    );
    let mut pair = op.clone();
    pair.capability.kind = "battery_charge_threshold".into();
    assert_eq!(
        service.apply(vec![op, pair], None, true, false, false).code,
        2
    );
}

#[cfg(target_os = "linux")]
mod linux_charging {
    use super::*;
    use crate::{
        hal::linux::battery::{Driver, tests::Tree},
        providers::generic::Generic,
    };
    use std::{fs, path::Path};

    fn restart(tree: &Tree, config: &Path) -> Engine {
        Engine::new(
            Box::new(Generic::from_kernel(tree.kernel(), true)),
            Some(config.to_owned()),
            Ok(Config::default()),
        )
    }

    fn limits(path: &Path) -> [u8; 2] {
        ["start", "end"].map(|key| {
            fs::read_to_string(path.join(format!("charge_control_{key}_threshold")))
                .unwrap()
                .trim()
                .parse()
                .unwrap()
        })
    }

    #[test]
    fn temporary_charge_previews_recovers_and_restores_original_limits() {
        let tree = Tree::new(Driver::ThinkPad);
        let dir = tree.add("BAT0", Some(40), 80);
        let storage = tempfile::tempdir().unwrap();
        let config = storage.path().join("config.toml");
        let record = config.with_added_extension("BAT0.full.json");
        tree.ac(false);
        let mut service = restart(&tree, &config);
        let mut req = set("battery_full", json!(true));
        assert_eq!(service.handle(req.clone()).code, 6);
        tree.ac(true);
        req.dry_run = true;
        let preview = service.handle(req.clone());
        assert_eq!(preview.code, 0, "{}", preview.message);
        assert_eq!(preview.data[0]["thresholds"], json!([99, 100]));
        assert!(!record.exists());
        assert_eq!(limits(&dir), [40, 80]);
        req.dry_run = false;
        for finish in ["timeout", "cancel", "full"] {
            fs::write(dir.join("status"), "Charging").unwrap();
            let changed = service.handle(req.clone());
            assert_eq!(changed.code, 0, "{} {}", changed.message, changed.data);
            assert_eq!(limits(&dir), [99, 100]);
            let charging = changed.snapshot.unwrap();
            let restore = charging
                .capabilities
                .iter()
                .find_map(|cap| cap.charge_restore.as_ref())
                .unwrap();
            assert_eq!((restore.start, restore.end), (Some(40), 80));
            let saved: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
            assert_eq!(restore.deadline_ms, saved["expires"].as_u64());
            let public = serde_json::to_string(&charging).unwrap();
            assert!(!public.contains(saved["pack"].as_str().unwrap()));
            let pair = charging
                .capabilities
                .iter()
                .find(|c| c.kind == "battery_charge_threshold")
                .unwrap();
            assert!(!pair.writable);
            assert_eq!(pair.status, crate::core::Status::ReadOnly);
            assert!(!fs::read_to_string(&record).unwrap().contains("private-"));
            assert_eq!(
                service
                    .handle(set("battery_charge_threshold", json!([30, 65])))
                    .code,
                6
            );
            drop(service);
            service = restart(&tree, &config);
            if finish == "full" {
                fs::write(dir.join("status"), "Full").unwrap();
            }
            service.tick();
            match finish {
                "timeout" => service.charge_tick(now_ms() + 5 * 60 * 60 * 1000),
                "cancel" => assert_eq!(service.handle(set("battery_full", json!(false))).code, 0),
                _ => (),
            }
            assert_eq!(limits(&dir), [40, 80], "{finish}");
            assert!(
                snapshot(&mut service)
                    .capabilities
                    .iter()
                    .all(|cap| cap.charge_restore.is_none())
            );
            assert!(!record.exists());
        }
    }

    #[test]
    fn rog_temporary_end_limit_only_restores_the_same_driver_cache() {
        let tree = Tree::new(Driver::Asus);
        let dir = tree.add("BATT", None, 80);
        let storage = tempfile::tempdir().unwrap();
        let config = storage.path().join("config.toml");
        let record = config.with_added_extension("BATT.full.json");
        let path = dir.join("charge_control_end_threshold");
        let end = || fs::read_to_string(&path).unwrap().trim().to_owned();
        tree.ac(true);
        let mut service = restart(&tree, &config);
        let mut request = set("battery_full", json!(true));
        request.dry_run = true;
        let preview = service.handle(request.clone());
        assert_eq!(preview.data[0]["thresholds"], 100);
        assert_eq!(preview.data[0]["driver_cached"], true);
        assert!(!record.exists());
        request.dry_run = false;
        assert_eq!(service.handle(request.clone()).code, 0);
        assert_eq!(end(), "100");
        assert!(!dir.join("charge_control_start_threshold").exists());
        let mut service = restart(&tree, &config);
        let active = snapshot(&mut service);
        let restore = active
            .capabilities
            .iter()
            .find_map(|cap| cap.charge_restore.as_ref())
            .unwrap();
        assert_eq!((restore.start, restore.end), (None, 80));
        assert!(restore.deadline_ms.is_some());
        assert!(
            !serde_json::to_string(&active)
                .unwrap()
                .contains("test-boot")
        );
        assert_eq!(service.handle(set("battery_full", json!(false))).code, 0);
        assert_eq!(end(), "80");
        assert!(!record.exists());
        assert_eq!(service.handle(request.clone()).code, 0);
        fs::write(&path, "70").unwrap();
        restart(&tree, &config).tick();
        assert_eq!(end(), "70");
        assert!(!record.exists());
        assert_eq!(restart(&tree, &config).handle(request).code, 0);
        let previous = fs::read_to_string(&record)
            .unwrap()
            .replace("test-boot", "previous-boot");
        fs::write(&record, previous).unwrap();
        let mut readonly = Engine::new(
            Box::new(Generic::from_kernel(tree.kernel(), false)),
            Some(config.clone()),
            Ok(Config::default()),
        );
        assert!(
            snapshot(&mut readonly)
                .alerts
                .iter()
                .any(|a| a.contains("70%"))
        );
        assert!(record.exists());
        let review = record.with_extension("manual.json");
        assert!(!review.exists());
        let mut reboot = restart(&tree, &config);
        reboot.tick();
        assert_eq!(end(), "100");
        assert!(!record.exists());
        assert!(review.exists());
        assert!(
            snapshot(&mut reboot)
                .alerts
                .iter()
                .any(|a| a.contains("driver cache reset") && a.contains("70%"))
        );

        let mut next = restart(&tree, &config);
        let state = snapshot(&mut next);
        assert!(
            state
                .alerts
                .iter()
                .any(|a| a.contains("battery limit 70 --device BATT"))
        );
        next.charge_tick(u64::MAX);
        assert_ne!(next.handle(set("battery_full", json!(false))).code, 0);
        assert_eq!(end(), "100");
        assert_eq!(next.handle(set("battery_charge_limit", json!(70))).code, 0);
        assert_eq!(end(), "70");
        assert!(!review.exists());
    }

    #[test]
    fn interrupted_pair_update_is_manual_even_if_the_full_pair_reappears() {
        let tree = Tree::new(Driver::ThinkPad);
        let dir = tree.add("BAT0", Some(40), 80);
        let storage = tempfile::tempdir().unwrap();
        let config = storage.path().join("config.toml");
        let record = config.with_added_extension("BAT0.full.json");
        let review = record.with_extension("manual.json");
        tree.ac(true);
        assert_eq!(
            restart(&tree, &config)
                .handle(set("battery_full", json!(true)))
                .code,
            0
        );

        // The same intermediate state can follow an interrupted start or
        // restore. Neither justifies overwriting a user's current limits.
        let start = dir.join("charge_control_start_threshold");
        fs::write(&start, "40").unwrap();
        fs::write(dir.join("status"), "Full").unwrap();
        let mut service = restart(&tree, &config);
        service.tick();
        assert_eq!(limits(&dir), [40, 100]);
        assert!(review.exists());
        assert!(!record.exists());
        let state = snapshot(&mut service);
        assert!(
            state
                .alerts
                .iter()
                .any(|a| a.contains("battery threshold 40 80 --device BAT0"))
        );
        assert!(
            state
                .capabilities
                .iter()
                .any(|c| c.kind == "battery_charge_threshold" && c.writable)
        );
        assert_ne!(service.handle(set("battery_full", json!(true))).code, 0);
        assert_ne!(service.handle(set("battery_full", json!(false))).code, 0);
        assert_eq!(limits(&dir), [40, 100]);

        // Model a crash between persisting the manual copy and unlinking the
        // active record, followed by an external switch to full charging.
        fs::copy(&review, &record).unwrap();
        fs::write(&start, "99").unwrap();
        let mut service = restart(&tree, &config);
        service.tick();
        service.charge_tick(u64::MAX);
        assert!(!record.exists());
        assert!(review.exists());
        assert_eq!(limits(&dir), [99, 100]);
        assert_ne!(service.handle(set("battery_full", json!(false))).code, 0);
        tree.ac(false);
        assert_eq!(
            service
                .handle(set("battery_charge_threshold", json!([40, 80])))
                .code,
            0
        );
        assert_eq!(limits(&dir), [40, 80]);
        assert!(!review.exists());
    }

    #[test]
    fn original_limit_of_one_hundred_is_not_mistaken_for_a_partial_update() {
        let tree = Tree::new(Driver::ThinkPad);
        let dir = tree.add("BAT0", Some(35), 100);
        let storage = tempfile::tempdir().unwrap();
        let config = storage.path().join("config.toml");
        tree.ac(true);
        let mut service = restart(&tree, &config);
        assert_eq!(service.handle(set("battery_full", json!(true))).code, 0);
        tree.ac(false);
        assert_eq!(service.handle(set("battery_full", json!(false))).code, 0);
        assert_eq!(limits(&dir), [35, 100]);
        let state = snapshot(&mut service);
        assert!(!state.alerts.iter().any(|a| a.contains("interrupted")));
    }

    #[test]
    fn recovery_never_overwrites_a_swapped_battery_or_an_external_edit() {
        let tree = Tree::new(Driver::ThinkPad);
        let dir = tree.add("BAT0", Some(42), 78);
        let storage = tempfile::tempdir().unwrap();
        let config = storage.path().join("config.toml");
        let record = config.with_added_extension("BAT0.full.json");
        tree.ac(true);
        let mut service = restart(&tree, &config);
        let req = set("battery_full", json!(true));
        assert_eq!(service.handle(req.clone()).code, 0);
        let serial = dir.join("serial_number");
        let original = fs::read(&serial).unwrap();
        fs::write(&serial, "new battery").unwrap();
        fs::write(dir.join("status"), "Full").unwrap();
        let mut service = restart(&tree, &config);
        service.tick();
        assert_eq!(limits(&dir), [99, 100]);
        assert!(record.exists());
        assert!(
            snapshot(&mut service)
                .capabilities
                .iter()
                .all(|cap| cap.charge_restore.is_none())
        );
        assert_ne!(service.handle(set("battery_full", json!(false))).code, 0);
        fs::write(serial, original).unwrap();
        fs::write(dir.join("charge_control_start_threshold"), "55").unwrap();
        let mut service = restart(&tree, &config);
        service.tick();
        assert_eq!(limits(&dir), [55, 100]);
        assert!(!record.exists());
        assert!(
            snapshot(&mut service)
                .alerts
                .iter()
                .any(|msg| msg.contains("changed externally"))
        );
        fs::write(&record, "invalid").unwrap();
        let mut service = restart(&tree, &config);
        assert_ne!(service.handle(req).code, 0);
        assert_eq!(limits(&dir), [55, 100]);
    }
}

#[test]
fn write_only_controls_require_an_individual_preview_and_never_claim_readback() {
    struct Commands(Arc<AtomicUsize>);
    impl Provider for Commands {
        fn probe(&mut self) -> Result<Snapshot> {
            Ok(Snapshot {
                ac_connected: Some(true),
                capabilities: vec![Capability {
                    kind: "thermal_profile".into(),
                    id: "asus.thermal_profile".into(),
                    condition: safety::ROG_UNCONFIRMED.into(),
                    source: "ATKACPI".into(),
                    controller: "asus-sci".into(),
                    device: "system".into(),
                    persistence: "command".into(),
                    writable: true,
                    verified: true,
                    choices: vec!["silent".into(), "turbo".into()],
                    status: crate::core::Status::Available,
                    ..Default::default()
                }],
                ..Default::default()
            })
        }
        fn write(&mut self, _: &Capability, value: &Value) -> Result<()> {
            assert_eq!(value, "turbo");
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }
    let writes = Arc::new(AtomicUsize::new(0));
    let mut engine = Engine::new(
        Box::new(Commands(writes.clone())),
        None,
        Ok(Config::default()),
    );
    let mut request = set("thermal_profile", json!("turbo"));
    request.confirmed = true;
    assert_eq!(engine.handle(request.clone()).code, 11);
    request.dry_run = true;
    let preview = engine.handle(request.clone());
    assert!(preview.success);
    assert_eq!(preview.data[0]["command"], true);
    assert_eq!(preview.data[0]["confirmation"], safety::ROG_UNCONFIRMED);
    let state = preview.snapshot.unwrap();
    let Action::Set { change } = &request.action else {
        unreachable!()
    };
    let op = safety::prepare(&state, change).unwrap();
    assert!(
        !engine
            .apply(vec![op.clone()], Some("gaming"), false, true, false)
            .success
    );
    assert!(!engine.apply(vec![op], None, false, true, true).success);
    request.dry_run = false;
    request.expected_revision = Some(state.revision + 1);
    assert_eq!(engine.handle(request.clone()).code, 6);
    assert_eq!(writes.load(Ordering::Relaxed), 0);
    request.expected_revision = Some(state.revision);
    let result = engine.handle(request);
    assert_eq!(writes.load(Ordering::Relaxed), 1);
    assert_eq!(result.code, 12);
    assert!(!result.success);
    assert_eq!(result.outcome(), Outcome::AcceptedWithoutReadback);
    assert!(
        !result
            .snapshot
            .as_ref()
            .unwrap()
            .alerts
            .iter()
            .any(|s| s.contains("Request accepted"))
    );
    assert_eq!(result.data[0]["status"], "unverified");
    assert!(result.data[0]["actual"].is_null());
    assert!(result.snapshot.unwrap().capabilities[0].current.is_null());
}

#[test]
fn thinkpad_desktop_restores_temporary_charge_only_for_the_original_pack() {
    use crate::core::{Battery, Status};
    use std::sync::Mutex;

    #[derive(Clone)]
    struct Pack(Arc<Mutex<([u8; 2], String)>>);
    impl Provider for Pack {
        fn probe(&mut self) -> Result<Snapshot> {
            let limits = self.0.lock().unwrap().0;
            Ok(Snapshot {
                ac_connected: Some(true),
                batteries: vec![Battery {
                    id: "BAT0".into(),
                    start: Some(limits[0]),
                    end: Some(limits[1]),
                    ..Default::default()
                }],
                capabilities: vec![Capability {
                    id: "BAT0.battery_charge_threshold.test".into(),
                    device: "BAT0".into(),
                    kind: "battery_charge_threshold".into(),
                    controller: "Lenovo PM Device".into(),
                    source: "IBMPMDRV".into(),
                    min: Some(0),
                    max: Some(100),
                    step: Some(1),
                    current: json!(limits),
                    status: Status::Available,
                    writable: true,
                    verified: true,
                    readable: true,
                    ..Default::default()
                }],
                ..Default::default()
            })
        }
        fn battery_identity(&mut self, _: &Capability) -> Result<String> {
            Ok(self.0.lock().unwrap().1.clone())
        }
        fn begin_full(&mut self, cap: &Capability, value: &Value) -> Result<()> {
            assert_eq!(value, &json!([99, 100]));
            self.write(cap, value)
        }
        fn write(&mut self, cap: &Capability, value: &Value) -> Result<()> {
            assert_eq!(cap.kind, "battery_charge_threshold");
            self.0.lock().unwrap().0 = serde_json::from_value(value.clone()).unwrap();
            Ok(())
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    let pack = Pack(Arc::new(Mutex::new(([40, 80], "a".repeat(64)))));
    let desktop = || Engine::desktop_controls(Box::new(pack.clone()), &path);
    let mut engine = desktop();
    let mut request = set("battery_full", json!(true));
    request.dry_run = true;
    let preview = engine.handle(request.clone());
    assert_eq!(preview.data[0]["thresholds"], json!([99, 100]));
    assert_eq!(pack.0.lock().unwrap().0, [40, 80]);
    request.expected_revision = Some(preview.snapshot.unwrap().revision);
    request.confirmed = true;
    request.dry_run = false;
    assert!(engine.handle(request).success);
    assert_eq!(pack.0.lock().unwrap().0, [99, 100]);
    drop(engine);
    pack.0.lock().unwrap().1 = "b".repeat(64);
    let mut other = desktop();
    snapshot(&mut other);
    other.charge_tick(u64::MAX);
    assert_eq!(pack.0.lock().unwrap().0, [99, 100]);
    pack.0.lock().unwrap().1 = "a".repeat(64);
    let mut restored = desktop();
    snapshot(&mut restored);
    restored.charge_tick(u64::MAX);
    assert_eq!(pack.0.lock().unwrap().0, [40, 80]);
}
