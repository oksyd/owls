use super::*;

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
    firmware::publish(&mut denied, &Err(lenovo::Error::Denied), false, false);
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
