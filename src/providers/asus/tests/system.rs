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
