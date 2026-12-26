use super::*;
use std::{fs, os::unix::fs::symlink, path::Path};
use tempfile::TempDir;

struct Fixture(TempDir);

impl Fixture {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn root(&self) -> &Path {
        self.0.path()
    }

    fn write(&self, path: &str, value: &str) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, value).unwrap();
    }

    fn provider(&self, allow_writes: bool) -> Generic {
        Generic::from_kernel(Linux::from_root(self.root()), allow_writes)
    }
}

#[test]
fn topology_and_utilization_have_no_host_dependencies() {
    let tree = Fixture::new();
    tree.write("sys/class/dmi/id/sys_vendor", "ASUS");
    tree.write("sys/class/dmi/id/chassis_type", "3");
    tree.write("sys/class/dmi/id/board_name", "Test");
    tree.write("sys/class/dmi/id/board_version", "1.0");
    tree.write("sys/class/dmi/id/board_serial", "private");
    tree.write("sys/class/power_supply/UPS0/type", "UPS");
    tree.write("sys/class/power_supply/AC0/type", "Mains");
    tree.write("sys/class/power_supply/AC0/online", "1");
    tree.write("sys/class/power_supply/BT0/type", "Battery");
    tree.write("sys/class/power_supply/BT0/scope", "Device");
    tree.write(
        "proc/meminfo",
        "MemTotal:  4000 kB\nMemAvailable:  1000 kB\n",
    );
    tree.write("proc/cpuinfo", "processor: 0\nmodel name: Test\nphysical id: 0\ncore id: 0\n\nprocessor: 1\nphysical id: 0\ncore id: 0\n");
    tree.write("proc/stat", "cpu 100 10 20 60 5 4 5 0 27 14\n");
    let mut provider = tree.provider(false);
    let first = provider.probe().unwrap();
    assert_eq!(first.device.kind, "desktop");
    assert_eq!(first.motherboard.revision, "1.0");
    assert_eq!((first.cpu.cores, first.cpu.threads), (Some(1), Some(2)));
    assert_eq!(first.cpu.utilization_percent, None);
    assert_eq!(first.memory.total_bytes, Some(4_096_000));
    assert_eq!(first.memory.utilization_percent, Some(75.0));
    assert!(first.batteries.is_empty());
    assert_eq!(first.ac_connected, Some(true));
    assert!(!json!(first).to_string().contains("private"));
    tree.write("proc/stat", "cpu 104 10 20 65 6 4 5 0 30 14\n");
    assert_eq!(
        provider.probe().unwrap().cpu.utilization_percent,
        Some(40.0)
    );
}

#[test]
fn distribution_only_uses_public_os_release_fields() {
    let tree = Fixture::new();
    tree.write(
        "usr/lib/os-release",
        "NAME=\"Debian GNU/Linux\"\nVERSION_ID=13\n",
    );
    tree.write("etc/hostname", "private");
    let os = || tree.provider(false).probe().unwrap().device.os;
    assert_eq!(os(), "Debian GNU/Linux 13");
    tree.write(
        "etc/os-release",
        "NAME='Ubuntu'\nVERSION_ID=\"26.04\"\nPRETTY_NAME=private\n",
    );
    assert_eq!(os(), "Ubuntu 26.04");
    tree.write("etc/os-release", "NAME=Ubuntu");
    assert_eq!(os(), "Ubuntu");
    tree.write("etc/os-release", "NAME=$(hostname)");
    assert_eq!(os(), "linux");
}

#[test]
fn storage_uses_fixed_whole_disks_and_caches_the_inventory() {
    let tree = Fixture::new();
    for name in [
        "nvme0n1",
        "nvme0n1p1",
        "sda",
        "sda1",
        "sdb",
        "sdc",
        "loop0",
        "dm-0",
        "mmcblk0",
        "mmcblk0boot0",
    ] {
        let base = format!("sys/block/{name}");
        tree.write(
            &format!("{base}/removable"),
            if name == "sdb" { "1" } else { "0" },
        );
        tree.write(&format!("{base}/size"), "3906250000");
        tree.write(&format!("{base}/device/model"), "Example SSD");
        tree.write(&format!("{base}/device/type"), "0");
        tree.write(&format!("{base}/device/serial"), "private");
    }
    tree.write("sys/block/sdc/device/model", "QEMU HARDDISK");
    tree.write("sys/block/sda/size", "18446744073709551615");
    tree.write("sys/block/mmcblk0/device/type", "MMC");
    tree.write("sys/block/mmcblk0/device/name", "eMMC");
    tree.write("sys/block/nvme0n1/queue/logical_block_size", "4096");
    let mut provider = tree.provider(false);
    let storage = provider.probe().unwrap().storage;
    assert_eq!(storage.len(), 3);
    assert_eq!(storage[0].model, "eMMC");
    assert_eq!(storage[1].size_bytes, Some(2_000_000_000_000));
    assert_eq!(storage[2].size_bytes, None);
    assert!(!json!(storage).to_string().contains("private"));
    fs::remove_dir_all(tree.root().join("sys/block")).unwrap();
    assert_eq!(provider.probe().unwrap().storage, storage);
    provider.storage = None;
    assert!(provider.probe().unwrap().storage.is_empty());
}

#[test]
fn gpu_names_use_local_pci_ids_and_vram_requires_an_active_driver() {
    let tree = Fixture::new();
    let gpu = "sys/bus/pci/devices/0000:01:00.0";
    tree.write("usr/share/misc/pci.ids", "8086  Intel\n\t1234  Other\n1002  AMD\n\t5678  Other\n\t\t1234  5678 Subsystem\n\t1234  Radeon Example\n");
    tree.write(&format!("{gpu}/power/runtime_status"), "suspended");
    tree.write(&format!("{gpu}/vendor"), "0x1002");
    tree.write(&format!("{gpu}/device"), "0x1234");
    tree.write(&format!("{gpu}/mem_info_vram_total"), "8589934592");
    symlink("amdgpu", tree.root().join(gpu).join("driver")).unwrap();
    fs::create_dir_all(tree.root().join("sys/class/drm/card0")).unwrap();
    symlink(
        tree.root().join(gpu),
        tree.root().join("sys/class/drm/card0/device"),
    )
    .unwrap();

    let mut provider = tree.provider(false);
    let card = provider.probe().unwrap().gpu.remove(0);
    assert_eq!(card.model, "Radeon Example");
    assert_eq!(card.vram_bytes, None);
    tree.write(&format!("{gpu}/power/runtime_status"), "active");
    assert_eq!(provider.probe().unwrap().gpu[0].vram_bytes, None);
    tree.write(&format!("{gpu}/mem_info_vram_vendor"), "samsung");
    assert_eq!(provider.probe().unwrap().gpu[0].vram_bytes, Some(8 << 30));
    tree.write(&format!("{gpu}/power/runtime_status"), "suspended");
    assert_eq!(provider.probe().unwrap().gpu[0].vram_bytes, None);
}

#[test]
fn batteries_remain_read_only_and_never_combine_different_units() {
    let tree = Fixture::new();
    for (file, value) in [
        ("BAT0/type", "Battery"),
        ("BAT0/capacity", "0"),
        ("BAT0/charge_full", "200"),
        ("BAT0/energy_full_design", "50000000"),
        ("BAT0/charge_control_end_threshold", "80"),
        ("BAT1/type", "Battery"),
        ("BAT1/energy_full", "45000000"),
        ("BAT1/energy_full_design", "50000000"),
        ("BAT1/power_now", "4123000"),
        ("BAT1/charge_control_start_threshold", "40"),
        ("BAT1/charge_control_end_threshold", "80"),
    ] {
        tree.write(&format!("sys/class/power_supply/{file}"), value);
    }
    let mut provider = tree.provider(true);
    let state = provider.probe().unwrap();
    assert_eq!(state.batteries[0].health_percent, None);
    assert_eq!(state.batteries[0].percent, Some(0.0));
    assert_eq!(state.batteries[1].health_percent, Some(90.0));
    assert_eq!(state.batteries[1].power_watts, Some(4.123));
    assert!(state.capabilities.iter().all(|c| !c.writable));
    let cap = state
        .capabilities
        .iter()
        .find(|c| c.kind == "battery_charge_threshold")
        .unwrap();
    assert_eq!(cap.current, json!([40, 80]));
    tree.write("sys/class/power_supply/BAT1/present", "0");
    assert!(provider.write(cap, &json!([55, 70])).is_err());
    assert_eq!(provider.probe().unwrap().batteries.len(), 1);
}

#[test]
fn sensor_ids_survive_renumbering_and_drm_does_not_read_gpu_telemetry() {
    let tree = Fixture::new();
    for (file, value) in [
        ("hwmon1/name", "coretemp"),
        ("hwmon1/temp1_input", "43250"),
        ("hwmon1/temp1_label", "Package id 0"),
        ("hwmon1/power1_input", "22000000"),
        ("hwmon2/name", "amdgpu"),
        ("hwmon2/temp1_input", "98000"),
        ("hwmon4/name", "nct6798"),
        ("hwmon4/fan1_input", "0"),
        ("hwmon4/in1_input", "11250"),
        ("hwmon4/temp1_input", "invalid"),
    ] {
        tree.write(&format!("sys/class/hwmon/{file}"), value);
    }
    tree.write("sys/devices/0000:01:00.0/power/runtime_status", "suspended");
    tree.write("sys/devices/0000:01:00.0/vendor", "0x1002");
    fs::create_dir_all(tree.root().join("sys/class/drm/card3")).unwrap();
    symlink(
        tree.root().join("sys/devices/0000:01:00.0"),
        tree.root().join("sys/class/drm/card3/device"),
    )
    .unwrap();
    let mut provider = tree.provider(true);
    let state = provider.probe().unwrap();
    assert_eq!(state.gpu[0].id, "0000:01:00.0");
    assert_eq!(state.gpu[0].state, "suspended");
    assert_eq!(state.gpu[0].temperature_celsius, None);
    assert_eq!(state.cpu.temperature_celsius, Some(43.25));
    let value = |id| state.sensors.iter().find(|s| s.id == id).unwrap().value;
    assert_eq!(value("coretemp.power1"), Some(22.0));
    assert_eq!(value("nct6798.fan1"), Some(0.0));
    assert_eq!(value("nct6798.temp1"), None);
    assert!(
        !state
            .sensors
            .iter()
            .any(|s| s.kind == "voltage" || s.source == "amdgpu")
    );
    fs::rename(
        tree.root().join("sys/class/hwmon/hwmon1"),
        tree.root().join("sys/class/hwmon/hwmon12"),
    )
    .unwrap();
    let second = provider.probe().unwrap();
    assert!(second.sensors.iter().any(|s| s.id == "coretemp.temp1"));
}

fn capability(provider: &mut Generic, kind: &str) -> Capability {
    provider
        .probe()
        .unwrap()
        .capabilities
        .into_iter()
        .find(|c| c.kind == kind)
        .unwrap()
}

#[test]
fn platform_profile_honors_opt_in_and_detects_conflicts_before_writing() {
    let tree = Fixture::new();
    let path = "sys/firmware/acpi/platform_profile";
    tree.write(path, "balanced\n");
    tree.write(
        "sys/firmware/acpi/platform_profile_choices",
        "quiet balanced performance private",
    );
    let mut reader = tree.provider(false);
    let cap = capability(&mut reader, "performance_profile");
    assert_eq!(cap.status, Status::ReadOnly);
    assert!(reader.write(&cap, &json!("performance")).is_err());
    let mut provider = tree.provider(true);
    let cap = capability(&mut provider, "performance_profile");
    assert_eq!(cap.status, Status::Available);
    assert_eq!(cap.choices, ["quiet", "balanced", "performance"]);
    for value in ["private", "unknown", "quiet\nperformance"] {
        assert!(provider.write(&cap, &json!(value)).is_err());
    }
    assert_eq!(
        fs::read_to_string(tree.root().join(path)).unwrap(),
        "balanced\n"
    );
    tree.write(path, "quiet\n");
    assert_eq!(
        provider
            .write(&cap, &json!("performance"))
            .unwrap_err()
            .code,
        6
    );
    let fresh = capability(&mut provider, "performance_profile");
    provider.write(&fresh, &json!("performance")).unwrap();
    assert_eq!(
        capability(&mut provider, "performance_profile").current,
        "performance"
    );
}

#[test]
fn keyboard_driver_and_range_must_match() {
    let tree = Fixture::new();
    let path = "sys/class/leds/tpacpi::kbd_backlight";
    tree.write(&format!("{path}/brightness"), "1\n");
    tree.write(&format!("{path}/max_brightness"), "2\n");
    let mut provider = tree.provider(true);
    let unverified = capability(&mut provider, "keyboard_backlight");
    assert_eq!(unverified.status, Status::Unverified);
    assert!(provider.write(&unverified, &json!(2)).is_err());
    let device = tree.root().join(path).join("device");
    fs::create_dir(&device).unwrap();
    symlink("thinkpad_acpi", device.join("driver")).unwrap();
    let verified = capability(&mut provider, "keyboard_backlight");
    for value in [json!(-1), json!(3), json!(1.5), json!("0")] {
        assert!(provider.write(&verified, &value).is_err());
    }
    provider.write(&verified, &json!(2)).unwrap();
    assert_eq!(capability(&mut provider, "keyboard_backlight").current, 2);
}

fn thinkpad() -> Fixture {
    let tree = Fixture::new();
    tree.write("sys/class/dmi/id/sys_vendor", "LENOVO");
    tree.write("sys/class/dmi/id/product_name", "21K9");
    tree.write("sys/class/dmi/id/product_version", "ThinkPad T14");
    tree
}

fn pointer(tree: &Fixture, index: u8, name: &str, bus: &str, props: &str, driver: &str) {
    let base = format!("sys/class/input/input{index}");
    for (file, value) in [
        ("name", name),
        ("id/bustype", bus),
        ("properties", props),
        ("inhibited", "0"),
        ("device/sensitivity", "128"),
        ("device/speed", "97"),
        ("device/press_to_select", "0"),
    ] {
        tree.write(&format!("{base}/{file}"), value);
    }
    symlink(driver, tree.root().join(base).join("device/driver")).unwrap();
}

#[test]
fn internal_pointers_allow_tuning_but_keep_an_alternative_enabled() {
    let tree = thinkpad();
    pointer(&tree, 1, "TPPS/2 IBM TrackPoint", "0011", "21", "psmouse");
    pointer(&tree, 2, "Synaptics TM3456", "001d", "5", "rmi4_physical");
    pointer(&tree, 3, "USB TrackPoint", "0003", "21", "psmouse");
    let mut provider = tree.provider(true);
    let stick = capability(&mut provider, "trackpoint");
    assert_eq!(stick.status, Status::ReadOnly);
    tree.write("sys/class/input/input2/capabilities/abs", "660800000000003");
    let stick = capability(&mut provider, "trackpoint");
    assert_eq!(stick.current, true);
    provider.write(&stick, &json!(false)).unwrap();
    assert_eq!(capability(&mut provider, "trackpoint").current, false);
    assert!(!capability(&mut provider, "touchpad").writable);
    let stick = capability(&mut provider, "trackpoint");
    provider.write(&stick, &json!(true)).unwrap();
    for (kind, value) in [
        ("trackpoint_speed", json!(129)),
        ("trackpoint_sensitivity", json!(149)),
        ("trackpoint_press_to_select", json!(true)),
        ("touchpad", json!(false)),
    ] {
        let cap = capability(&mut provider, kind);
        assert!(provider.write(&cap, &json!(256)).is_err());
        provider.write(&cap, &value).unwrap();
        assert_eq!(capability(&mut provider, kind).current, value);
    }
    assert_eq!(
        fs::read_to_string(
            tree.root()
                .join("sys/class/input/input3/device/sensitivity")
        )
        .unwrap(),
        "128"
    );
    assert!(!capability(&mut tree.provider(false), "trackpoint_speed").writable);
}

#[test]
fn pointer_replacement_and_changed_ownership_are_rejected() {
    let tree = thinkpad();
    pointer(&tree, 4, "TPPS/2 IBM TrackPoint", "0011", "21", "psmouse");
    let mut provider = tree.provider(true);
    let speed = capability(&mut provider, "trackpoint_speed");
    let path = "sys/class/input/input4/device/speed";
    fs::rename(tree.root().join(path), tree.root().join("old")).unwrap();
    tree.write(path, "97");
    assert_eq!(provider.write(&speed, &json!(150)).unwrap_err().code, 6);
    let speed = capability(&mut provider, "trackpoint_speed");
    tree.write("sys/class/dmi/id/product_version", "IdeaPad");
    assert!(provider.write(&speed, &json!(130)).is_err());
    assert!(
        !provider
            .probe()
            .unwrap()
            .capabilities
            .iter()
            .any(|c| c.kind.starts_with("trackpoint"))
    );
}

#[test]
fn thinklight_requires_independent_status_and_no_trigger() {
    let tree = thinkpad();
    let led = "sys/class/leds/tpacpi::thinklight";
    tree.write(&format!("{led}/brightness"), "0");
    tree.write(&format!("{led}/max_brightness"), "1");
    tree.write(&format!("{led}/trigger"), "[none] timer");
    let device = tree.root().join(led).join("device");
    fs::create_dir(&device).unwrap();
    symlink("thinkpad_acpi", device.join("driver")).unwrap();
    let mut provider = tree.provider(true);
    tree.write(
        "proc/acpi/ibm/light",
        "status:\tunknown\ncommands:\ton, off",
    );
    assert!(
        !provider
            .probe()
            .unwrap()
            .capabilities
            .iter()
            .any(|c| c.kind == "keyboard_thinklight")
    );
    tree.write("proc/acpi/ibm/light", "status:\toff\ncommands:\ton, off");
    let cap = capability(&mut provider, "keyboard_thinklight");
    tree.write(&format!("{led}/trigger"), "none [timer]");
    assert!(provider.write(&cap, &json!(true)).is_err());
    tree.write(&format!("{led}/trigger"), "[none] timer");
    provider.write(&cap, &json!(true)).unwrap();
    tree.write("proc/acpi/ibm/light", "status:\ton\n");
    assert_eq!(
        capability(&mut provider, "keyboard_thinklight").current,
        true
    );
}

fn lmi_fixture() -> Fixture {
    let tree = thinkpad();
    let lmi = "sys/devices/virtual/firmware-attributes/thinklmi";
    tree.write(&format!("{lmi}/authentication/Admin/is_enabled"), "0");
    tree.write(&format!("{lmi}/attributes/pending_reboot"), "0");
    tree.write(&format!("{lmi}/attributes/save_settings"), "single");
    for key in [
        "FnCtrlKeySwap",
        "BootDisplayDevice",
        "SecureBoot",
        "Password",
    ] {
        let path = format!("{lmi}/attributes/{key}");
        tree.write(&format!("{path}/current_value"), "Disable");
        tree.write(&format!("{path}/type"), "enumeration");
        tree.write(&format!("{path}/possible_values"), "Disable;Enable");
    }
    let class = tree.root().join("sys/class/firmware-attributes");
    fs::create_dir_all(&class).unwrap();
    symlink(tree.root().join(lmi), class.join("thinklmi")).unwrap();
    tree
}

#[test]
fn firmware_requires_known_keys_single_save_no_auth_and_clean_state() {
    let tree = lmi_fixture();
    let lmi = "sys/class/firmware-attributes/thinklmi";
    let mut provider = tree.provider(true);
    let state = provider.probe().unwrap();
    assert_eq!(
        state
            .capabilities
            .iter()
            .filter(|c| c.kind == "firmware")
            .count(),
        2
    );
    let cap = state
        .capabilities
        .iter()
        .find(|c| c.device == "FnCtrlKeySwap")
        .unwrap();
    assert!(cap.writable && cap.reboot && !cap.restorable);
    assert!(
        !state
            .capabilities
            .iter()
            .find(|c| c.device == "BootDisplayDevice")
            .unwrap()
            .writable
    );
    assert!(
        !tree
            .provider(false)
            .probe()
            .unwrap()
            .capabilities
            .iter()
            .any(|c| c.writable)
    );
    assert!(provider.write(cap, &json!("Enable,other")).is_err());
    for (attribute, value, original) in [
        ("authentication/Admin/is_enabled", "1", "0"),
        ("attributes/pending_reboot", "1", "0"),
        ("attributes/save_settings", "bulk", "single"),
        (
            "attributes/FnCtrlKeySwap/possible_values",
            "Disable;Other",
            "Disable;Enable",
        ),
    ] {
        tree.write(&format!("{lmi}/{attribute}"), value);
        assert!(provider.write(cap, &json!("Enable")).is_err());
        assert!(
            !tree
                .provider(true)
                .probe()
                .unwrap()
                .capabilities
                .iter()
                .any(|c| c.writable)
        );
        tree.write(&format!("{lmi}/{attribute}"), original);
    }
    provider.write(cap, &json!("Enable")).unwrap();
    assert_eq!(
        fs::read_to_string(
            tree.root()
                .join(lmi)
                .join("attributes/FnCtrlKeySwap/current_value")
        )
        .unwrap(),
        "Enable\n"
    );
}

#[test]
fn turbo_is_inverted_and_reset_needs_a_known_default() {
    let tree = Fixture::new();
    let path = "sys/devices/system/cpu/intel_pstate/no_turbo";
    tree.write(path, "1");
    tree.write("sys/devices/system/cpu/intel_pstate/status", "active");
    let mut provider = tree.provider(true);
    let state = provider.probe().unwrap();
    let change = crate::core::Change {
        kind: "cpu_boost".into(),
        device: None,
        value: json!("default"),
    };
    assert_eq!(
        crate::core::safety::prepare(&state, &change)
            .unwrap_err()
            .code,
        3
    );
    let cap = capability(&mut provider, "cpu_boost");
    assert_eq!(cap.current, false);
    assert!(provider.write(&cap, &json!(1)).is_err());
    provider.write(&cap, &json!(true)).unwrap();
    assert_eq!(fs::read_to_string(tree.root().join(path)).unwrap(), "0\n");
    assert_eq!(capability(&mut provider, "cpu_boost").current, true);
}

#[test]
fn panel_brightness_checks_device_binding_supported_steps_and_actual_output() {
    for (vendor, model) in [
        ("LENOVO", "ThinkPad T14"),
        ("ASUSTeK COMPUTER INC.", "ROG Zephyrus"),
    ] {
        let tree = Fixture::new();
        tree.write("sys/class/dmi/id/sys_vendor", vendor);
        tree.write("sys/class/dmi/id/product_name", model);
        tree.write("sys/class/dmi/id/chassis_type", "10");
        let gpu = tree.root().join("sys/devices/pci0000:00/0000:00:02.0");
        let panel = gpu.join("drm/card0/card0-eDP-1/intel_backlight");
        let class = tree.root().join("sys/class/backlight");
        let driver = tree.root().join("sys/bus/pci/drivers/i915");
        for dir in [&panel, &class, &driver] {
            fs::create_dir_all(dir).unwrap();
        }
        symlink(&driver, gpu.join("driver")).unwrap();
        symlink(&gpu, panel.join("device")).unwrap();
        symlink(&panel, class.join("intel_backlight")).unwrap();
        for (key, value) in [
            ("type", "raw"),
            ("max_brightness", "200"),
            ("brightness", "100"),
            ("bl_power", "0"),
        ] {
            fs::write(panel.join(key), format!("{value}\n")).unwrap();
        }
        let actual = panel.join("actual_brightness");
        let requested = panel.join("brightness");
        fs::hard_link(&requested, &actual).unwrap();
        let kind = "display_brightness";
        assert!(!capability(&mut tree.provider(false), kind).writable);
        let mut provider = tree.provider(true);
        let cap = capability(&mut provider, kind);
        assert!(cap.writable);
        assert_eq!(cap.current, 50);
        assert_eq!(provider.write(&cap, &json!(0)).unwrap_err().code, 2);
        // A stalled embedded controller does not own procfs or the
        // graphics driver's backlight. Keep both paths usable.
        tree.write("proc/meminfo", "MemTotal: 4000 kB\nMemAvailable: 2000 kB\n");
        let (release, wait) = std::sync::mpsc::channel();
        provider.platform.sample(
            &mut Snapshot::default(),
            Duration::from_millis(10),
            move |_, _| wait.recv().unwrap(),
        );
        let state = provider.probe().unwrap();
        assert!(state.capabilities.iter().any(|cap| {
            cap.id == "monitor.memory.utilization" && cap.verified && cap.current == json!(50.0)
        }));
        let cap = capability(&mut provider, kind);
        provider.write(&cap, &json!(75)).unwrap();
        release.send(()).unwrap();
        assert_eq!(fs::read_to_string(&actual).unwrap(), "150\n");
        let cap = capability(&mut provider, kind);
        fs::write(&requested, "120\n").unwrap();
        assert_eq!(provider.write(&cap, &json!(90)).unwrap_err().code, 6);
        assert_eq!(fs::read_to_string(&actual).unwrap(), "120\n");
        fs::remove_file(&actual).unwrap();
        fs::write(&actual, "120\n").unwrap();
        let cap = capability(&mut provider, kind);
        assert_eq!(provider.write(&cap, &json!(80)).unwrap_err().code, 12);
        assert!(!capability(&mut provider, kind).writable);
        fs::write(&actual, "2").unwrap();
        fs::write(&requested, "2").unwrap();
        fs::write(panel.join("max_brightness"), "4").unwrap();
        assert_eq!(
            capability(&mut provider, kind).choices,
            ["25", "50", "75", "100"]
        );
        symlink(&panel, class.join("unknown")).unwrap();
        assert!(
            !provider
                .probe()
                .unwrap()
                .capabilities
                .iter()
                .any(|c| c.kind == kind)
        );
        fs::remove_file(class.join("unknown")).unwrap();
        fs::remove_file(gpu.join("driver")).unwrap();
        assert!(
            !provider
                .probe()
                .unwrap()
                .capabilities
                .iter()
                .any(|c| c.kind == kind)
        );
    }
}

fn strix(model: &str) -> Fixture {
    let tree = Fixture::new();
    tree.write("sys/class/dmi/id/chassis_type", "3");
    tree.write("sys/class/dmi/id/board_vendor", "ASUSTeK COMPUTER INC.");
    tree.write("sys/class/dmi/id/board_name", model);
    tree
}

fn chip(
    tree: &Fixture,
    index: u32,
    parent: &str,
    driver: &str,
    name: &str,
    files: &[(&str, &str)],
) {
    let class = tree.root().join("sys/class/hwmon");
    let node = format!("hwmon{index}");
    let device = tree.root().join("sys/devices/platform").join(parent);
    let bus = if driver == "asus_wmi_sensors" {
        "wmi"
    } else {
        "platform"
    };
    let driver = tree
        .root()
        .join("sys/bus")
        .join(bus)
        .join("drivers")
        .join(driver);
    let dir = device.join("hwmon").join(&node);
    for path in [&class, &dir, &driver] {
        fs::create_dir_all(path).unwrap();
    }
    if !device.join("driver").exists() {
        symlink(driver, device.join("driver")).unwrap();
    }
    symlink(&device, dir.join("device")).unwrap();
    symlink(&dir, class.join(node)).unwrap();
    fs::write(dir.join("name"), name).unwrap();
    for (file, value) in files {
        fs::write(dir.join(file), value).unwrap();
    }
}

#[test]
fn strix_board_sources_and_units_follow_driver_bindings_without_pin_guesses() {
    let tree = strix("ROG STRIX X570-E GAMING");
    chip(
        &tree,
        1,
        "asus-ec-sensors",
        "asus-ec-sensors",
        "asusec",
        &[
            ("in0_input", "1136"),
            ("in0_label", "CPU Core"),
            ("curr1_input", "18000"),
            ("curr1_label", "CPU"),
            ("fan1_input", "930"),
            ("fan1_label", "CPU_Opt"),
            ("temp1_input", "45250"),
            ("temp1_label", "VRM"),
        ],
    );
    chip(
        &tree,
        2,
        "nct6775.656",
        "nct6775",
        "nct6798",
        &[
            ("in2_input", "1180"),
            ("in2_label", "+12V"),
            ("fan1_input", "0"),
            ("temp2_input", "37000"),
            ("temp2_label", "SYSTIN"),
        ],
    );
    chip(
        &tree,
        3,
        "it87.656",
        "it87",
        "it8689",
        &[
            ("fan3_input", "1200"),
            ("temp2_input", "41000"),
            ("in0_input", "4000"),
        ],
    );
    chip(
        &tree,
        4,
        "wrong",
        "asus-nb-wmi",
        "asusec",
        &[("in0_input", "1000")],
    );
    chip(
        &tree,
        5,
        "suspended",
        "nct6775",
        "nct6799",
        &[("fan1_input", "3700")],
    );
    tree.write(
        "sys/devices/platform/suspended/power/runtime_status",
        "suspended",
    );
    let hwmon = tree.root().join("sys/class/hwmon");
    symlink(hwmon.join("hwmon1"), hwmon.join("hwmon6")).unwrap();
    let state = tree.provider(true).probe().unwrap();
    assert_eq!(
        state
            .controllers
            .iter()
            .filter(|v| v.starts_with("asusec@"))
            .count(),
        1
    );
    for (id, kind, unit, value) in [
        ("asusec@asus-ec-sensors.in0", "voltage", "V", 1.136),
        ("asusec@asus-ec-sensors.curr1", "current", "A", 18.),
        ("asusec@asus-ec-sensors.temp1", "temperature", "°C", 45.25),
        ("asusec@asus-ec-sensors.fan1", "fan", "RPM", 930.),
        ("nct6798@nct6775.656.fan1", "fan", "RPM", 0.),
        ("nct6798@nct6775.656.temp2", "temperature", "°C", 37.),
        ("it8689@it87.656.fan3", "fan", "RPM", 1200.),
    ] {
        let mut samples = state.sensors.iter().filter(|s| s.id == id);
        let sample = samples.next().unwrap_or_else(|| panic!("{id}"));
        assert!(samples.next().is_none());
        assert_eq!(sample.source, id.rsplit_once('.').unwrap().0);
        assert_eq!(sample.device, "motherboard");
        assert_eq!(
            (sample.kind.as_str(), sample.unit.as_str(), sample.value),
            (kind, unit, Some(value))
        );
        let cap = state
            .capabilities
            .iter()
            .find(|c| c.id == format!("monitor.{id}"))
            .unwrap();
        assert!(cap.verified && cap.readable && !cap.writable);
        assert_eq!(cap.kind, format!("{kind}_monitoring"));
    }
    assert!(
        state
            .sensors
            .iter()
            .all(|s| !s.source.ends_with("@wrong") && !s.source.ends_with("@suspended"))
    );
    assert_eq!(
        state.sensors.iter().filter(|s| s.kind == "voltage").count(),
        1
    );
    assert_eq!(state.cpu.temperature_celsius, None);
    tree.write("sys/class/dmi/id/chassis_type", "10");
    assert!(
        tree.provider(true)
            .probe()
            .unwrap()
            .sensors
            .iter()
            .all(|s| s.kind != "voltage" && s.kind != "current")
    );
}

#[test]
fn strix_faults_invalid_samples_and_missing_probes_are_unavailable() {
    let tree = strix("ROG STRIX B550-E GAMING");
    chip(
        &tree,
        1,
        "asus-ec-sensors",
        "asus-ec-sensors",
        "asusec",
        &[
            ("in0_input", "-1"),
            ("in1_input", "32767"),
            ("in1_fault", ""),
            ("curr1_input", "9000"),
            ("curr1_enable", "0"),
            ("temp1_input", "-40000"),
            ("temp1_label", "T_Sensor"),
            ("temp2_input", "240000"),
            ("temp3_input", "-128000"),
            ("fan1_input", "65535"),
            ("fan2_input", "-5"),
            ("fan3_input", "1e6"),
            ("fan4_input", "1240"),
            ("fan4_fault", "1"),
            ("pwm1", "240"),
            ("fan0_input", "2000"),
            ("temp+8_input", "45000"),
        ],
    );
    let state = tree.provider(true).probe().unwrap();
    let samples: Vec<_> = state
        .sensors
        .iter()
        .filter(|s| s.device == "motherboard")
        .collect();
    assert_eq!(samples.len(), 10);
    assert!(
        samples
            .iter()
            .all(|s| s.status == "unavailable" && s.value.is_none())
    );
}

#[test]
fn unmatched_boards_do_not_poll_legacy_asus_wmi() {
    for name in ["asus_wmi_sensors", "asuswmisensors"] {
        let tree = strix("PRIME X470-PRO");
        chip(
            &tree,
            1,
            "wmi.0",
            "asus_wmi_sensors",
            name,
            &[("fan1_input", "1500")],
        );
        let mut provider = tree.provider(false);
        provider.legacy = Arc::new(Legacy::fixture());
        assert!(
            provider
                .probe()
                .unwrap()
                .sensors
                .iter()
                .all(|s| s.device != "motherboard")
        );
    }
}

#[test]
fn strix_legacy_wmi_is_opt_in_single_sample_and_never_reused_after_rebind() {
    let tree = strix("ROG STRIX X470-F GAMING");
    chip(
        &tree,
        1,
        "wmi.0",
        "asus_wmi_sensors",
        "asus_wmi_sensors",
        &[
            ("in0_input", "12160"),
            ("in0_label", "+12V Voltage"),
            ("fan1_input", "1530"),
            ("fan1_label", "Water Pump RPM"),
            ("fan2_input", "3030"),
            ("fan2_label", "AIO Pump RPM"),
            ("fan3_input", "530"),
            ("fan3_label", "Water Flow RPM"),
        ],
    );
    let mut provider = tree.provider(true);
    let initial = provider.probe().unwrap();
    let source = "asus_wmi_sensors@wmi.0";
    assert!(initial.controllers.iter().any(|c| c == source));
    assert!(
        initial
            .sensors
            .iter()
            .filter(|s| s.source == source)
            .all(|s| s.value.is_none())
    );
    assert_eq!(
        initial.sensors.iter().filter(|s| s.kind == "pump").count(),
        2
    );
    provider.legacy = Arc::new(Legacy::fixture());
    let first = provider.probe().unwrap();
    let find = |s: &Snapshot| {
        s.sensors
            .iter()
            .find(|v| v.id == "asus_wmi_sensors@wmi.0.fan1")
            .cloned()
    };
    let pump = find(&first).unwrap();
    assert_eq!(pump.status, "cached");
    let rail = first
        .sensors
        .iter()
        .find(|s| s.id == "asus_wmi_sensors@wmi.0.in0")
        .unwrap();
    assert_eq!(rail.value, Some(12.16));
    assert_eq!(rail.status, "cached");
    let cap = first
        .capabilities
        .iter()
        .find(|c| c.id == "monitor.asus_wmi_sensors@wmi.0.fan1")
        .unwrap();
    assert!(cap.readable && !cap.writable);
    assert_eq!(cap.updated_at, pump.timestamp);
    assert_eq!(
        (pump.value, pump.kind.as_str(), pump.unit.as_str()),
        (Some(1530.), "pump", "RPM")
    );
    assert_eq!(pump.timestamp, first.timestamp);
    tree.write("sys/class/hwmon/hwmon1/fan1_input", "0");
    let later = provider.probe().unwrap();
    assert_eq!(find(&later).unwrap(), pump);
    let sample = provider
        .kernel
        .monitors(true, &provider.legacy, first.timestamp + 100_000);
    assert_eq!(sample[0].timestamp, first.timestamp);
    let hwmon = tree.root().join("sys/class/hwmon");
    fs::rename(hwmon.join("hwmon1"), tree.root().join("old")).unwrap();
    chip(
        &tree,
        2,
        "wmi.0",
        "asus_wmi_sensors",
        "asus_wmi_sensors",
        &[("fan1_input", "2500")],
    );
    assert!(find(&provider.probe().unwrap()).is_none());
}
