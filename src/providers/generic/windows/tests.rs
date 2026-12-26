use super::*;

#[test]
fn rog_discovery_receives_the_current_pack_and_driver_without_duplicating_inventory() {
    let mut state = Snapshot {
        batteries: vec![Battery {
            id: "battery-0123456789abcdef".into(),
            ..Default::default()
        }],
        gpu: vec![Gpu {
            vendor: "NVIDIA".into(),
            driver: "example".into(),
            ..Default::default()
        }],
        ac_connected: Some(true),
        history: vec!["service".into()],
        ..Default::default()
    };
    let input = rog_input(&state);
    assert!(input.history.is_empty());
    assert_eq!(input.ac_connected, Some(true));
    let mut source = Source::<()>::default();
    source
        .begin(input, |_, sample| {
            assert_eq!(sample.batteries[0].id, "battery-0123456789abcdef");
            assert_eq!(sample.gpu[0].driver, "example");
        })
        .finish(&mut state, source::deadline());
    assert!(state.alerts.is_empty());
    assert_eq!(state.batteries.len(), 1);
    assert_eq!(state.gpu.len(), 1);
}

fn pack(id: &str) -> battery::Pack {
    battery::Pack {
        id: id.into(),
        model: "Pack".into(),
        status: "Charging",
        percent: Some(40.),
        health: Some(95.),
        cycles: Some(16),
        design_wh: Some(50.),
        full_wh: Some(47.5),
        remaining_wh: Some(19.),
        power_watts: Some(20.),
        volts: Some(12.),
        temperature_celsius: Some(32.),
    }
}

#[test]
fn dual_batteries_replace_aggregate_and_keep_independent_sensors() {
    let power = || win32::Power {
        ac: Some(true),
        percent: Some(50),
        charging: true,
    };
    let mut state = Snapshot::default();
    batteries(
        &mut state,
        power(),
        battery::Batteries {
            packs: vec![pack("A"), pack("B")],
            external: true,
        },
    );
    monitor(&mut state, "win32");
    assert_eq!(state.batteries.len(), 2);
    assert_eq!(state.ac_connected, Some(true));
    for id in ["A", "B"] {
        let caps = state.capabilities.iter().filter(|c| c.device == id);
        assert!(
            caps.clone()
                .any(|c| c.kind == "battery_health" && c.current == 95.0)
        );
        assert!(caps.clone().any(|c| c.kind == "voltage_monitoring"));
        assert!(caps.clone().any(|c| c.kind == "temperature_monitoring"));
        assert!(caps.clone().any(|c| c.kind == "power_monitoring"));
        assert!(caps.into_iter().all(|c| c.readable && !c.writable));
    }
    let mut fallback = Snapshot::default();
    batteries(
        &mut fallback,
        power(),
        battery::Batteries {
            external: true,
            ..Default::default()
        },
    );
    assert!(fallback.batteries.is_empty());
    batteries(&mut fallback, power(), battery::Batteries::default());
    assert_eq!(fallback.batteries[0].id, "battery-total");
}

#[test]
fn bios_values_and_input_policy_never_enable_writes() {
    let mut state = Snapshot::default();
    firmware::publish(
        &mut state,
        &Ok(lenovo::Bios {
            current: [
                ("TrackPoint".into(), "Automatic".into()),
                ("FnCtrlKeySwap".into(), "Enable".into()),
            ]
            .into(),
            ..Default::default()
        }),
        false,
        false,
        1,
    );
    assert!(
        state
            .capabilities
            .iter()
            .any(|c| c.kind == "trackpoint" && c.current == "Automatic")
    );
    assert!(
        state
            .capabilities
            .iter()
            .any(|c| c.device == "FnCtrlKeySwap" && c.current == "Enable")
    );
    let mut provider = Generic::new(true);
    for cap in &state.capabilities {
        assert!(!cap.writable && !cap.restorable && cap.status == Status::ReadOnly);
        assert_eq!(provider.write(cap, &json!("Disable")).unwrap_err().code, 3);
    }
    let mut denied = Snapshot::default();
    firmware::publish(&mut denied, &Err(lenovo::Error::Denied), false, false, 1);
    assert_eq!(denied.capabilities[0].status, Status::PermissionDenied);
    assert!(!denied.capabilities[0].readable);
}

#[test]
fn driver_presence_is_not_a_power_or_control_reading() {
    let mut state = Snapshot::default();
    let device = |name: &str, status| devices::Device {
        key: "example".into(),
        pci: None,
        vram_bytes: Some(8 << 30),
        name: name.into(),
        version: "1.2.3".into(),
        manufacturer: "Vendor".into(),
        state: status,
    };
    driver(&mut state, device("GPU", devices::State::Started), true);
    driver(
        &mut state,
        device(
            "ASUS System Control Interface V3",
            devices::State::NotStarted,
        ),
        false,
    );
    assert_eq!(state.gpu[0].state, "unknown");
    assert_eq!(state.gpu[0].vram_bytes, Some(8 << 30));
    assert_eq!(state.capabilities[1].status, Status::Unavailable);
    assert!(state.capabilities.iter().all(|c| !c.writable));
}
#[test]
fn a_completed_scan_can_be_replaced_on_the_same_two_second_poll() {
    let now = Instant::now();
    let previous = now - Duration::from_millis(2100);
    let (tx, rx) = mpsc::channel();
    tx.send(50).unwrap();
    let mut samples = Inventory {
        started: Some(previous),
        pending: Some(rx),
        data: Some((now - Duration::from_millis(4200), 25)),
    };
    // Keep the next scan pending so we can observe both generations.
    let (release, wait) = mpsc::channel();
    assert_eq!(
        samples.refresh(2, move || wait.recv().unwrap_or_default()),
        Some(&50)
    );
    assert!(samples.started.unwrap() >= now);
    assert!(samples.pending.is_some());
    release.send(75).unwrap();
}
