use super::*;

const CURVES: &str = "sys/devices/platform/asus-nb-wmi/hwmon/hwmon47";
const RAW: &str = "sys/devices/platform/asus-nb-wmi/hwmon/hwmon33";
const PROFILE: &str = "sys/devices/platform/asus-nb-wmi/platform-profile/platform-profile-3";

fn laptop() -> Tree {
    let tree = Tree::notebook();
    tree.put(&format!("{RAW}/name"), "asus");
    tree.put(&format!("{CURVES}/name"), "asus_custom_fan_curve");
    tree.put(&format!("{PROFILE}/name"), "asus-wmi");
    tree.put(&format!("{PROFILE}/profile"), "balanced");
    tree.link("sys/class/platform-profile/platform-profile-3", PROFILE);
    for index in 1..=3 {
        tree.put(&format!("{RAW}/pwm{index}_enable"), "2");
        tree.put(
            &format!("{CURVES}/pwm{index}_enable"),
            if index == 2 { "1" } else { "2" },
        );
        for n in 1..=8 {
            let point = format!("{CURVES}/pwm{index}_auto_point{n}");
            tree.put(&format!("{point}_temp"), &(25 + n * 5).to_string());
            tree.put(&format!("{point}_pwm"), &(60 + n * 20).to_string());
        }
    }
    tree
}

#[test]
fn global_auto_only_disables_custom_curves_and_preserves_points() {
    let tree = laptop();
    let disabled = tree.provider(false).probe().unwrap();
    assert_eq!(cap(&disabled, "fan_mode").status, Status::ReadOnly);
    let mut provider = tree.provider(true);
    let before = provider.probe().unwrap();
    let mode = cap(&before, "fan_mode");
    assert!(mode.verified && mode.writable && !mode.restorable);
    assert_eq!(mode.device, "system");
    assert_eq!(mode.choices, ["auto"]);
    assert_eq!(mode.current, "custom");
    for unsupported in [json!("custom"), json!("silent"), json!(3), json!(0)] {
        assert_eq!(provider.write(mode, &unsupported).unwrap_err().code, 2);
    }
    provider.write(mode, &json!("auto")).unwrap();
    let after = provider.probe().unwrap();
    assert_eq!(cap(&after, "fan_mode").current, "auto");
    assert!(!cap(&after, "fan_mode").writable);
    assert!(
        after
            .capabilities
            .iter()
            .filter(|c| c.kind == "fan_curve")
            .all(|c| c.current == "auto" && !c.writable)
    );
    for previous in before
        .capabilities
        .iter()
        .filter(|c| c.kind == "fan_curve_points")
    {
        let observed = after
            .capabilities
            .iter()
            .find(|c| c.id == previous.id)
            .unwrap();
        assert_eq!(observed.current, previous.current);
    }
    for index in 1..=3 {
        let read_node =
            |dir| fs::read_to_string(tree.root().join(format!("{dir}/pwm{index}_enable"))).unwrap();
        assert_eq!(read_node(RAW), "2");
        assert_eq!(read_node(CURVES), if index == 2 { "2\n" } else { "2" });
    }
}

#[test]
fn changing_policy_curve_or_override_blocks_a_stale_restore() {
    let tree = laptop();
    let mut provider = tree.provider(true);
    let snapshot = provider.probe().unwrap();
    let mode = cap(&snapshot, "fan_mode");
    let assert_conflict = |provider: &mut Generic| {
        assert_eq!(provider.write(mode, &json!("auto")).unwrap_err().code, 6);
    };
    tree.put(&format!("{PROFILE}/profile"), "performance");
    assert_conflict(&mut provider);
    tree.put(&format!("{PROFILE}/profile"), "balanced");
    tree.put(&format!("{CURVES}/pwm1_auto_point8_pwm"), "222");
    assert_conflict(&mut provider);
    tree.put(&format!("{CURVES}/pwm1_auto_point8_pwm"), "220");
    tree.put(&format!("{RAW}/pwm3_enable"), "0");
    assert_conflict(&mut provider);
    assert!(!cap(&provider.probe().unwrap(), "fan_mode").writable);
    tree.put(&format!("{RAW}/pwm3_enable"), "2");
    tree.put(&format!("{CURVES}/pwm3_auto_point3_temp"), "bad");
    assert!(!cap(&provider.probe().unwrap(), "fan_mode").verified);
    tree.put(&format!("{CURVES}/pwm3_auto_point3_temp"), "40");
    tree.armoury();
    tree.put(&format!("{FW}/attributes/pending_reboot"), "1");
    assert!(!cap(&provider.probe().unwrap(), "fan_mode").writable);
    assert_eq!(
        fs::read_to_string(tree.root().join(format!("{CURVES}/pwm2_enable"))).unwrap(),
        "1"
    );
}

#[test]
fn missing_profile_or_replaced_hwmon_node_blocks_auto() {
    let tree = laptop();
    let mut provider = tree.provider(true);
    tree.put(&format!("{PROFILE}/name"), "not-asus");
    assert!(!cap(&provider.probe().unwrap(), "fan_mode").verified);
    tree.put(&format!("{WMI}/throttle_thermal_policy"), "1");
    let snapshot = provider.probe().unwrap();
    let mode = cap(&snapshot, "fan_mode");
    assert!(mode.writable);
    let channel = format!("{CURVES}/pwm2_enable");
    fs::rename(tree.root().join(&channel), tree.root().join("foreign")).unwrap();
    tree.link(&channel, "foreign");
    assert_eq!(provider.write(mode, &json!("auto")).unwrap_err().code, 6);
    assert!(!cap(&provider.probe().unwrap(), "fan_mode").writable);
    assert_eq!(
        fs::read_to_string(tree.root().join("foreign")).unwrap(),
        "1"
    );
}

#[test]
fn incomplete_driver_acknowledgement_never_triggers_another_write() {
    let tree = laptop();
    // These ordinary files do not implicitly deactivate peers as the kernel
    // does. Two active nodes model a partial firmware acknowledgement.
    tree.put(&format!("{CURVES}/pwm1_enable"), "1");
    let mut provider = tree.provider(true);
    let state = provider.probe().unwrap();
    assert_eq!(
        provider
            .write(cap(&state, "fan_mode"), &json!("auto"))
            .unwrap_err()
            .code,
        12
    );
    assert_eq!(
        fs::read_to_string(tree.root().join(format!("{CURVES}/pwm1_enable"))).unwrap(),
        "2\n"
    );
    assert_eq!(
        fs::read_to_string(tree.root().join(format!("{CURVES}/pwm2_enable"))).unwrap(),
        "1"
    );
}

#[test]
fn unknown_channel_and_broken_raw_mode_block_the_whole_bank() {
    let tree = laptop();
    let mut provider = tree.provider(true);
    let previous = provider.probe().unwrap();
    tree.put(&format!("{CURVES}/pwm4_enable"), "1");
    let current = provider.probe().unwrap();
    assert!(
        !current
            .capabilities
            .iter()
            .any(|c| c.kind == "fan_mode" && c.writable)
    );
    assert_eq!(
        provider
            .write(cap(&previous, "fan_mode"), &json!("auto"))
            .unwrap_err()
            .code,
        6
    );
    fs::remove_file(tree.root().join(format!("{CURVES}/pwm4_enable"))).unwrap();
    fs::remove_file(tree.root().join(format!("{RAW}/pwm2_enable"))).unwrap();
    tree.link(&format!("{RAW}/pwm2_enable"), "removed");
    assert!(!cap(&provider.probe().unwrap(), "fan_mode").writable);
}

#[test]
fn activating_stored_curves_requires_a_complete_bank_and_preserves_the_points() {
    let tree = laptop();
    tree.put(&format!("{CURVES}/pwm2_enable"), "2");
    for index in 1..=3 {
        tree.put(&format!("{CURVES}/pwm{index}_auto_point8_pwm"), "255");
    }
    let mut provider = tree.provider(true);
    let state = provider.probe().unwrap();
    let mode = cap(&state, "fan_mode");
    assert!(mode.writable);
    assert_eq!(mode.choices, ["custom"]);
    assert_eq!(
        prepare(&state, "fan_mode", json!("custom")).unwrap(),
        "custom"
    );
    assert!(prepare(&state, "fan_mode", json!("manual")).is_err());
    let point = format!("{CURVES}/pwm2_auto_point3_temp");
    tree.put(&point, "35");
    assert_eq!(provider.write(mode, &json!("custom")).unwrap_err().code, 6);
    assert!(!cap(&provider.probe().unwrap(), "fan_mode").writable);
    tree.put(&point, "40");
    let before = provider.probe().unwrap();
    provider
        .write(cap(&before, "fan_mode"), &json!("custom"))
        .unwrap();
    let after = provider.probe().unwrap();
    assert_eq!(cap(&after, "fan_mode").choices, ["auto"]);
    assert_eq!(prepare(&after, "fan_mode", json!("auto")).unwrap(), "auto");
    for index in 1..=3 {
        assert_eq!(
            fs::read_to_string(tree.root().join(format!("{CURVES}/pwm{index}_enable"))).unwrap(),
            "1\n"
        );
        assert_eq!(
            fs::read_to_string(tree.root().join(format!("{RAW}/pwm{index}_enable"))).unwrap(),
            "2"
        );
    }
    for c in before
        .capabilities
        .iter()
        .filter(|c| c.kind == "fan_curve_points")
    {
        assert!(
            after
                .capabilities
                .iter()
                .any(|a| a.id == c.id && a.current == c.current)
        );
    }
}
