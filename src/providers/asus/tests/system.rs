use super::*;

#[test]
fn post_sound_mcu_and_lid_switches_read_back_and_restore_on_supported_drivers() {
    for modern in [false, true] {
        let tree = Tree::notebook();
        let kinds = ["boot_sound", "mcu_powersave", "lid_resume"];
        if modern {
            tree.armoury();
            for key in kinds {
                tree.enumeration(key, "0", "0;1");
            }
        }
        for key in kinds {
            tree.put(&format!("{WMI}/{key}"), "0");
        }
        let mut provider = tree.provider(true);
        let locked = tree.provider(false).probe().unwrap();
        for key in kinds {
            assert_eq!(cap(&locked, key).status, Status::ReadOnly);
            let snapshot = provider.probe().unwrap();
            let switch = cap(&snapshot, key);
            assert_eq!(switch.device, "system");
            let use_fw = modern && key != "lid_resume";
            assert_eq!(
                switch.controller,
                if use_fw {
                    "asus-armoury"
                } else {
                    "asus-nb-wmi"
                }
            );
            assert!(switch.writable && switch.verified && switch.restorable);
            assert_eq!(provider.write(switch, &json!(1)).unwrap_err().code, 2);
            provider.write(switch, &json!(true)).unwrap();
            let fresh = provider.probe().unwrap();
            assert_eq!(cap(&fresh, key).current, true);
            if use_fw {
                assert_eq!(
                    fs::read_to_string(tree.root().join(format!("{WMI}/{key}"))).unwrap(),
                    "0"
                );
            }
            provider.write(cap(&fresh, key), &switch.current).unwrap();
            assert_eq!(cap(&provider.probe().unwrap(), key).current, false);
        }
    }
}

#[test]
fn handheld_unknown_enum_and_pending_restart_stay_read_only() {
    let tree = Tree::notebook();
    tree.armoury();
    tree.enumeration("mcu_powersave", "0", "0;1;2");
    tree.put(&format!("{WMI}/mcu_powersave"), "1");
    tree.put(&format!("{WMI}/lid_resume"), "0");
    let mut provider = tree.provider(true);
    let state = provider.probe().unwrap();
    assert!(!cap(&state, "mcu_powersave").writable);
    tree.put(&format!("{WMI}/boot_sound"), "0");
    tree.link(&format!("{FW}/attributes/boot_sound"), "unavailable");
    assert!(
        !provider
            .probe()
            .unwrap()
            .capabilities
            .iter()
            .any(|c| c.kind == "boot_sound" && c.writable)
    );
    tree.put(&format!("{FW}/attributes/pending_reboot"), "1");
    assert_eq!(
        provider
            .write(cap(&state, "lid_resume"), &json!(true))
            .unwrap_err()
            .code,
        6
    );
    assert!(!cap(&provider.probe().unwrap(), "lid_resume").writable);
    tree.put(&format!("{FW}/attributes/pending_reboot"), "0");
    tree.enumeration("mcu_powersave", "0", "0;1");
    tree.put("sys/class/dmi/id/product_name", "ROG Ally X");
    let handheld = provider.probe().unwrap();
    assert!(!cap(&handheld, "mcu_powersave").writable);
    assert!(!cap(&handheld, "lid_resume").verified);
}

#[test]
fn extra_firmware_telemetry_and_legacy_fppt_are_read_only() {
    let tree = Tree::notebook();
    tree.armoury();
    tree.enumeration("dgpu_power_state", "0", "0;1");
    tree.put(&format!("{WMI}/charge_mode"), "3");
    tree.put(&format!("{WMI}/ppt_fppt"), "70");
    let state = tree.provider(true).probe().unwrap();
    assert_eq!(cap(&state, "gpu_dgpu_power_state").current, false);
    assert_eq!(cap(&state, "charge_mode").current, 3);
    let limit = cap(&state, "cpu_power_limit");
    assert_eq!(limit.current, 70);
    assert_eq!(limit.device, "ppt_pl3_fppt");
    assert!(!limit.verified);
    assert!(state.capabilities.iter().all(|c| !c.writable));
}

fn tuning(tree: &Tree, name: &str, current: &str, min: &str, max: &str) {
    tree.put("sys/class/power_supply/AC/type", "Mains");
    tree.put("sys/class/power_supply/AC/online", "1");
    for (key, value) in [
        ("type", "integer"),
        ("current_value", current),
        ("default_value", max),
        ("min_value", min),
        ("max_value", max),
        ("scalar_increment", "5"),
    ] {
        tree.put(&format!("{FW}/attributes/{name}/{key}"), value);
    }
}

#[test]
fn armoury_tunables_bind_to_power_source_limits_and_driver_readback() {
    let tree = Tree::notebook();
    tree.armoury();
    tuning(&tree, "ppt_pl1_spl", "35", "15", "65");
    let mut provider = tree.provider(true);
    let get = |provider: &mut Generic| cap(&provider.probe().unwrap(), "cpu_power_limit").clone();
    assert!(!get(&mut tree.provider(false)).writable);
    let first = get(&mut provider);
    assert!(first.verified && first.writable && first.restorable);
    let state = provider.probe().unwrap();
    assert_eq!(prepare(&state, "cpu_power_limit", json!(40)).unwrap(), 40);
    for bad in [json!(10), json!(44), json!(70), json!(1.5), json!(false)] {
        assert!(prepare(&state, "cpu_power_limit", bad.clone()).is_err());
        assert_eq!(
            provider
                .write(cap(&state, "cpu_power_limit"), &bad)
                .unwrap_err()
                .code,
            2
        );
    }
    provider
        .write(cap(&state, "cpu_power_limit"), &json!(40))
        .unwrap();
    let fresh = get(&mut provider);
    assert_eq!(fresh.current, 40);
    assert_eq!(provider.write(&first, &json!(35)).unwrap_err().code, 6);
    let dir = format!("{FW}/attributes/ppt_pl1_spl");
    tree.put(&format!("{dir}/max_value"), "75");
    assert_eq!(provider.write(&fresh, &json!(45)).unwrap_err().code, 6);
    tree.put(&format!("{dir}/max_value"), "65");
    tree.put("sys/class/power_supply/AC/online", "0");
    assert_eq!(provider.write(&fresh, &json!(50)).unwrap_err().code, 6);
    assert_eq!(get(&mut provider).current, 40);
    tree.put(&format!("{FW}/attributes/pending_reboot"), "1");
    assert!(!get(&mut provider).writable);
    tree.put(&format!("{FW}/attributes/pending_reboot"), "0");
    tree.put(&format!("{dir}/default_value"), "65535");
    assert!(!get(&mut provider).writable);
    tree.put(&format!("{dir}/default_value"), "65");
    tree.put(&format!("{dir}/scalar_increment"), "0");
    assert!(!get(&mut provider).writable);
}

#[test]
fn gpu_tuning_rechecks_runtime_and_never_enables_base_tgp_writes() {
    let tree = Tree::notebook();
    tree.armoury();
    tuning(&tree, "nv_dynamic_boost", "15", "5", "25");
    tuning(&tree, "nv_base_tgp", "80", "50", "90");
    tuning(&tree, "nv_temp_target", "80", "75", "85");
    let device = "sys/class/drm/card0/device";
    tree.put(&format!("{device}/vendor"), "0x10de");
    tree.put(&format!("{device}/device"), "0x1234");
    tree.link(&format!("{device}/driver"), "sys/bus/pci/drivers/nvidia");
    let runtime = format!("{device}/power/runtime_status");
    tree.put(&runtime, "active");
    let mut provider = tree.provider(true);
    let snapshot = provider.probe().unwrap();
    let boost = cap(&snapshot, "gpu_power_limit");
    assert_eq!(boost.device, "nv_dynamic_boost");
    assert!(boost.writable);
    assert_eq!(
        prepare(&snapshot, "gpu_power_limit", json!(20)).unwrap(),
        20
    );
    assert_eq!(
        prepare(&snapshot, "gpu_temperature_target", json!(75)).unwrap(),
        75
    );
    assert!(prepare(&snapshot, "gpu_temperature_target", json!(90)).is_err());
    assert!(
        snapshot
            .capabilities
            .iter()
            .any(|c| c.device == "nv_base_tgp" && !c.writable)
    );
    provider.write(boost, &json!(20)).unwrap();
    provider
        .write(cap(&snapshot, "gpu_temperature_target"), &json!(75))
        .unwrap();
    let fresh = provider.probe().unwrap();
    assert_eq!(cap(&fresh, "gpu_temperature_target").current, 75);
    assert_eq!(cap(&fresh, "gpu_power_limit").current, 20);
    tree.put(&runtime, "suspended");
    assert_eq!(
        provider
            .write(cap(&fresh, "gpu_power_limit"), &json!(15))
            .unwrap_err()
            .code,
        6
    );
    let sleeping = provider.probe().unwrap();
    assert!(!cap(&sleeping, "gpu_temperature_target").readable);
    assert!(!cap(&sleeping, "gpu_power_limit").writable);
}

#[test]
fn white_keyboard_ignores_generic_rgb_commands_but_keeps_brightness() {
    use std::os::unix::fs::PermissionsExt;
    let tree = Tree::notebook();
    tree.put("sys/class/dmi/id/board_name", "GU603HM");
    let led = "sys/class/leds/asus::kbd_backlight";
    tree.link(&format!("{led}/device"), WMI);
    tree.put(&format!("{led}/brightness"), "2");
    tree.put(&format!("{led}/max_brightness"), "3");
    tree.put(&format!("{led}/kbd_rgb_mode"), "");
    tree.put(
        &format!("{led}/kbd_rgb_mode_index"),
        "cmd mode red green blue speed",
    );
    let path = tree.root().join(format!("{led}/kbd_rgb_mode"));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o200)).unwrap();
    let snapshot = tree.provider(true).probe().unwrap();
    assert_eq!(cap(&snapshot, "keyboard_backlight").current, 2);
    assert!(
        !snapshot
            .capabilities
            .iter()
            .any(|c| c.device == "keyboard" && c.kind.starts_with("rgb_"))
    );
}

#[test]
fn keyboard_rgb_uses_the_advertised_channel_order_and_respects_triggers() {
    let tree = Tree::notebook();
    let led = "sys/class/leds/asus::kbd_backlight";
    tree.link(&format!("{led}/device"), WMI);
    tree.put(&format!("{led}/multi_index"), "green blue red");
    tree.put(&format!("{led}/multi_intensity"), "16 32 48");
    tree.put(&format!("{led}/multi_max_intensity"), "255 255 255");
    tree.put(&format!("{led}/brightness"), "1");
    tree.put(&format!("{led}/max_brightness"), "3");
    tree.put(&format!("{led}/trigger"), "[none] timer");
    let mut provider = tree.provider(true);
    let snapshot = provider.probe().unwrap();
    let rgb = cap(&snapshot, "rgb_color");
    assert_eq!(rgb.current, "#301020");
    assert!(rgb.writable && rgb.restorable);
    assert_eq!(
        prepare(&snapshot, "rgb_color", json!("#326496")).unwrap(),
        "#326496"
    );
    assert_eq!(provider.write(rgb, &json!("#123")).unwrap_err().code, 2);
    provider.write(rgb, &json!("#326496")).unwrap();
    let fresh = provider.probe().unwrap();
    assert_eq!(cap(&fresh, "rgb_color").current, "#326496");
    assert_eq!(
        fs::read_to_string(tree.root().join(format!("{led}/multi_intensity"))).unwrap(),
        "100 150 50\n"
    );
    assert_eq!(
        fs::read_to_string(tree.root().join(format!("{led}/brightness"))).unwrap(),
        "1"
    );
    tree.put(&format!("{led}/trigger"), "none [timer]");
    assert_eq!(
        provider
            .write(cap(&fresh, "rgb_color"), &json!("#000000"))
            .unwrap_err()
            .code,
        6
    );
    assert!(!cap(&provider.probe().unwrap(), "rgb_color").writable);
    tree.put(&format!("{led}/multi_index"), "red red blue");
    assert!(
        !provider
            .probe()
            .unwrap()
            .capabilities
            .iter()
            .any(|c| c.kind == "rgb_color")
    );
}

#[test]
fn hid_keyboard_brightness_requires_the_bound_asus_device() {
    let tree = Tree::notebook();
    let hid = "sys/devices/pci0000:00/0003:0B05:1866.0001";
    let led = format!("{hid}/leds/asus::kbd_backlight");
    tree.link("sys/class/leds/asus::kbd_backlight", &led);
    tree.link(&format!("{led}/device"), hid);
    tree.link(&format!("{hid}/driver"), "sys/bus/hid/drivers/asus");
    tree.put(&format!("{led}/brightness"), "1");
    tree.put(&format!("{led}/max_brightness"), "3");
    tree.put(&format!("{hid}/uevent"), "HID_ID=0003:00000000:00001866");
    let mut provider = tree.provider(true);
    assert!(!cap(&provider.probe().unwrap(), "keyboard_backlight").writable);
    tree.put(&format!("{hid}/uevent"), "HID_ID=0003:00000B05:00001866");
    let snapshot = provider.probe().unwrap();
    let bright = cap(&snapshot, "keyboard_backlight");
    assert!(bright.writable);
    provider.write(bright, &json!(2)).unwrap();
    assert_eq!(
        cap(&provider.probe().unwrap(), "keyboard_backlight").current,
        2
    );
}

#[test]
fn keyboard_rgb_mode_is_a_temporary_command_only_with_exact_abi() {
    use std::os::unix::fs::PermissionsExt;
    let tree = Tree::notebook();
    let led = "sys/class/leds/asus::kbd_backlight";
    tree.link(&format!("{led}/device"), WMI);
    let path = tree.root().join(format!("{led}/kbd_rgb_mode"));
    tree.put(&format!("{led}/kbd_rgb_mode"), "");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o200)).unwrap();
    tree.put(
        &format!("{led}/kbd_rgb_mode_index"),
        "cmd mode red green blue speed",
    );
    let mut provider = tree.provider(true);
    let snapshot = provider.probe().unwrap();
    let rgb = cap(&snapshot, "rgb_color");
    assert!(rgb.writable && !rgb.readable && !rgb.restorable && rgb.current.is_null());
    assert_eq!(
        prepare(&snapshot, "rgb_color", json!("#12ab34")).unwrap(),
        "#12AB34"
    );
    provider.write(rgb, &json!("#12ab34")).unwrap();
    tree.put(
        &format!("{led}/kbd_rgb_mode_index"),
        "cmd mode green red blue speed",
    );
    assert_eq!(provider.write(rgb, &json!("#010203")).unwrap_err().code, 6);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "0 0 18 171 52 1\n");
}
