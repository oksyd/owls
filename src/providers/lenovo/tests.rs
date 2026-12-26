//! Every node, including procfs and firmware acknowledgements, is synthetic.
use super::*;
use crate::{core::Provider, providers::generic::Generic};
use std::{
    fs,
    os::unix::fs::symlink,
    path::Path,
    thread,
    time::{Duration, Instant},
};

const FW: &str = "sys/devices/virtual/firmware-attributes/thinklmi";
const SCREEN: &str = "sys/class/drm/privacy_screen-thinkpad_acpi";
const LCD: &str = "proc/acpi/ibm/lcdshadow";
const FAN: &str = "sys/devices/platform/thinkpad_hwmon/hwmon/hwmon47";
const WATCHDOG: &str = "sys/bus/platform/drivers/thinkpad_hwmon/fan_watchdog";

struct Tree(tempfile::TempDir);

impl Tree {
    fn new() -> Self {
        let tree = Self(tempfile::tempdir().unwrap());
        tree.put("sys/class/dmi/id/sys_vendor", "LENOVO");
        tree.put("sys/class/dmi/id/product_name", "21AB");
        tree.put("sys/class/dmi/id/product_family", "ThinkPad P");
        tree.put("sys/class/dmi/id/board_name", "21AB");
        tree.put("sys/class/dmi/id/bios_version", "P-001");
        tree.put("sys/class/dmi/id/chassis_type", "10");
        tree.put(&format!("{FW}/authentication/Admin/is_enabled"), "0");
        tree.put(&format!("{FW}/attributes/save_settings"), "single");
        tree.put(&format!("{FW}/attributes/pending_reboot"), "0");
        tree.link("sys/class/firmware-attributes/thinklmi", FW);
        tree
    }

    fn root(&self) -> &Path {
        self.0.path()
    }
    fn put(&self, path: &str, value: &str) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, value).unwrap();
    }
    fn get(&self, path: &str) -> String {
        fs::read_to_string(self.root().join(path)).unwrap()
    }
    fn link(&self, path: &str, target: &str) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(self.root().join(target), path).unwrap();
    }
    fn setting(&self, key: &str, current: &str, choices: &str) {
        let dir = format!("{FW}/attributes/{key}");
        self.put(&format!("{dir}/current_value"), current);
        self.put(&format!("{dir}/type"), "enumeration");
        self.put(&format!("{dir}/possible_values"), choices);
    }
    fn provider(&self, enabled: bool) -> Generic {
        Generic::from_kernel(Linux::from_root(self.root()), enabled)
    }
    fn screen(&self) {
        self.link(
            &format!("{SCREEN}/device/driver"),
            "sys/bus/platform/drivers/thinkpad_acpi",
        );
        self.put(&format!("{SCREEN}/hw_state"), "Disabled");
        self.put(&format!("{SCREEN}/sw_state"), "Disabled");
        self.put(LCD, "status:\t0\ncommands:\t0, 1\n");
    }
    fn fan(&self, level: u8) {
        self.put(&format!("{FAN}/name"), "thinkpad");
        self.put(&format!("{FAN}/pwm1_enable"), "1");
        self.put(
            &format!("{FAN}/pwm1"),
            &(u16::from(level) * 255 / 7).to_string(),
        );
        self.put("proc/acpi/ibm/fan",&format!("level:\t{level}\ncommands:\tlevel <level> (<level> is 0-7, auto, disengaged, full-speed)\n"));
        self.put("sys/module/thinkpad_acpi/parameters/fan_control", "Y");
        self.put(WATCHDOG, "30");
    }
    fn card(&self, index: u8, discrete: bool) {
        let (id, vendor, driver) = if index == 0 {
            ("0000:00:02.0", "0x8086", "i915")
        } else {
            ("0000:01:00.0", "0x10de", "nvidia")
        };
        let path = format!("sys/devices/pci0000:00/{id}");
        self.put(&format!("{path}/vendor"), vendor);
        self.put(&format!("{path}/device"), "0x7212");
        self.put(&format!("{path}/class"), "0x030000");
        self.put(&format!("{path}/power/runtime_status"), "active");
        self.link(
            &format!("{path}/driver"),
            &format!("sys/bus/pci/drivers/{driver}"),
        );
        self.link(&format!("sys/bus/pci/devices/{id}"), &path);
        let card = format!("sys/class/drm/card{index}");
        self.put(&format!("{card}/dev"), &format!("226:{index}"));
        self.link(&format!("{card}/device"), &path);
        let owner = index == u8::from(discrete);
        self.put(&format!("{path}/boot_vga"), if owner { "1" } else { "0" });
        if owner {
            self.put(&format!("{card}-eDP-1/status"), "connected");
            self.put(&format!("{card}-eDP-1/enabled"), "enabled");
        }
    }
    fn graphics(discrete: bool) -> Self {
        let tree = Self::new();
        tree.setting(
            "GraphicsDevice",
            if discrete {
                "DiscreteGfx"
            } else {
                "SwitchableGfx"
            },
            "DiscreteGfx;SwitchableGfx",
        );
        tree.setting("BootDisplayDevice", "LCD", "LCD;ExternalDisplay");
        tree.put("sys/class/power_supply/AC/type", "Mains");
        tree.put("sys/class/power_supply/AC/online", "1");
        tree.put(
            "proc/self/mountinfo",
            "25 1 0:10 / /proc rw - proc proc rw\n",
        );
        tree.put(
            "proc/devices",
            "Character devices:\n195 nvidia-frontend\n226 drm\n",
        );
        fs::create_dir_all(tree.root().join("proc/1/fd")).unwrap();
        if !discrete {
            tree.card(0, false);
        }
        tree.card(1, discrete);
        tree
    }
    fn await_command(&self, path: &str, prefix: &str) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !self.get(path).starts_with(prefix) {
            assert!(Instant::now() < deadline, "missing command");
            thread::sleep(Duration::from_millis(1));
        }
    }
}

fn cap(provider: &mut Generic, id: &str) -> Capability {
    provider
        .probe()
        .unwrap()
        .capabilities
        .into_iter()
        .find(|c| c.id == id)
        .unwrap()
}

#[test]
fn firmware_accepts_only_exact_enumerations_and_honors_dependencies() {
    let tree = Tree::new();
    for key in [
        "KeyboardBeep",
        "StartupOptionKeys",
        "FnKeyAsPrimary",
        "FnLock",
        "FnKeyLock",
        "AlwaysOnUSB",
        "WakeOnLANDock",
        "OnByAcAttach",
        "ChargeInBatteryMode",
    ] {
        tree.setting(key, "Disable", "Disable;Enable");
    }
    tree.setting("CPUPowerManagement", "Disable", "Automatic;Disable");
    tree.setting("WakeOnLAN", "ACOnly", "ACOnly;Disable;ACandBattery");
    tree.setting(
        "AdaptiveThermalManagementAC",
        "Balanced",
        "Balanced;MaximizePerformance",
    );
    let mut provider = tree.provider(true);
    assert!(!cap(&mut provider, "think-lmi.ChargeInBatteryMode").writable);
    for (key, value) in [
        ("KeyboardBeep", "Enable"),
        ("StartupOptionKeys", "Enable"),
        ("CPUPowerManagement", "Automatic"),
        ("FnKeyAsPrimary", "Enable"),
        ("FnLock", "Enable"),
        ("FnKeyLock", "Enable"),
        ("AlwaysOnUSB", "Enable"),
        ("ChargeInBatteryMode", "Enable"),
        ("WakeOnLAN", "ACandBattery"),
        ("WakeOnLANDock", "Enable"),
        ("OnByAcAttach", "Enable"),
        ("AdaptiveThermalManagementAC", "MaximizePerformance"),
    ] {
        let setting = cap(&mut provider, &format!("think-lmi.{key}"));
        assert!(setting.writable && setting.verified && setting.reboot && !setting.restorable);
        assert_eq!(
            provider
                .write(&setting, &json!("Enable,Disable"))
                .unwrap_err()
                .code,
            2
        );
        provider.write(&setting, &json!(value)).unwrap();
        assert_eq!(
            tree.get(&format!("{FW}/attributes/{key}/current_value"))
                .trim(),
            value
        );
    }
    for choices in ["Disable;Enable;", "Enable;Enable", "Disable;Enable;Other"] {
        tree.setting("AlwaysOnUSB", "Disable", choices);
        assert!(!cap(&mut provider, "think-lmi.AlwaysOnUSB").writable);
    }
    tree.setting("WakeOnLAN", "Disable", "Disable;Enable");
    assert!(!cap(&mut provider, "think-lmi.WakeOnLAN").writable);
}

#[test]
fn privacy_guard_requires_consensus_no_lock_and_writable_proc_driver() {
    let tree = Tree::new();
    tree.screen();
    let id = "thinkpad_acpi.display_privacy_guard";
    let mut provider = tree.provider(true);
    let original = cap(&mut provider, id);
    assert!(original.writable && original.restorable && original.current == false);
    tree.setting("ePrivacyLock", "Enable", "Disable;Enable");
    assert_eq!(provider.write(&original, &json!(true)).unwrap_err().code, 6);
    assert!(!cap(&mut provider, id).writable);
    tree.setting("ePrivacyLock", "Disable", "Disable;Enable");
    tree.put(&format!("{SCREEN}/hw_state"), "Enabled, locked");
    let locked = cap(&mut provider, id);
    assert!(locked.current == true && !locked.writable);
    tree.put(&format!("{SCREEN}/hw_state"), "Disabled");
    tree.put(&format!("{SCREEN}/sw_state"), "Enabled");
    assert!(!cap(&mut provider, id).writable);
    tree.put(&format!("{SCREEN}/sw_state"), "Disabled");
    let fresh = cap(&mut provider, id);
    thread::scope(|s| {
        s.spawn(|| {
            tree.await_command(LCD, "1");
            tree.put(&format!("{SCREEN}/sw_state"), "Enabled");
            tree.put(&format!("{SCREEN}/hw_state"), "Enabled");
            tree.put(LCD, "status:\t1\ncommands:\t0, 1\n");
        });
        provider.write(&fresh, &json!(true)).unwrap();
    });
    assert_eq!(cap(&mut provider, id).current, true);
    fs::remove_file(tree.root().join(LCD)).unwrap();
    assert!(!cap(&mut provider, id).writable);
}

#[test]
fn fan_only_returns_manual_non_emergency_level_to_automatic_control() {
    let tree = Tree::new();
    tree.link(
        "sys/devices/platform/thinkpad_hwmon/driver",
        "sys/bus/platform/drivers/thinkpad_hwmon",
    );
    tree.fan(4);
    let mut provider = tree.provider(true);
    let id = "thinkpad_acpi.fan_mode";
    let manual = cap(&mut provider, id);
    assert!(manual.writable && !manual.restorable);
    assert_eq!(manual.choices, ["auto"]);
    for unsupported in [json!("manual"), json!(0), json!("full-speed")] {
        assert_eq!(provider.write(&manual, &unsupported).unwrap_err().code, 2);
    }
    tree.put(WATCHDOG, "0");
    assert_eq!(provider.write(&manual, &json!("auto")).unwrap_err().code, 6);
    let snapshot = provider.probe().unwrap();
    let request = |value| crate::core::Change {
        kind: "fan_mode".into(),
        device: Some("system".into()),
        value,
    };
    assert!(crate::core::safety::prepare(&snapshot, &request(json!("custom"))).is_err());
    let op = crate::core::safety::prepare(&snapshot, &request(json!("auto"))).unwrap();
    provider.write(&op.capability, &op.desired()).unwrap();
    assert_eq!(cap(&mut provider, id).current, "auto");
    assert_eq!(tree.get(WATCHDOG), "0");
    assert_eq!(tree.get(&format!("{FAN}/pwm1")), "145");
    tree.fan(7);
    assert!(!cap(&mut provider, id).writable);
    tree.put(&format!("{FAN}/pwm1_enable"), "0");
    assert!(!cap(&mut provider, id).writable);
    tree.fan(4);
    tree.put("sys/module/thinkpad_acpi/parameters/fan_control", "N");
    assert!(!cap(&mut provider, id).writable);
    tree.fan(4);
    let fresh = cap(&mut provider, id);
    provider.write(&fresh, &json!("auto")).unwrap();
    assert_eq!(cap(&mut provider, id).current, "auto");
    assert_eq!(tree.get(&format!("{FAN}/pwm1")), "145");
    assert_eq!(tree.get(WATCHDOG), "30");
}

#[test]
fn gpu_uses_dedicated_permission_and_requires_a_firmware_acknowledgement() {
    let tree = Tree::graphics(false);
    tree.screen();
    let mut provider = tree.provider(true);
    let raw = cap(&mut provider, "think-lmi.GraphicsDevice");
    assert!(!raw.writable);
    assert!(provider.write(&raw, &json!("DiscreteGfx")).is_err());
    let hybrid = cap(&mut provider, "think-lmi.gpu.mode");
    assert_eq!(hybrid.choices, ["hybrid", "discrete"]);
    assert_eq!(hybrid.current, "hybrid");
    assert!(hybrid.verified && hybrid.writable);
    assert!(provider.check_gpu(&hybrid, &json!("eco")).is_err());
    let path = format!("{FW}/attributes/GraphicsDevice/current_value");
    provider.check_gpu(&hybrid, &json!("discrete")).unwrap();
    assert_eq!(tree.get(&path), "SwitchableGfx");
    thread::scope(|s| {
        s.spawn(|| {
            tree.await_command(&path, "DiscreteGfx");
            tree.put(&path, "DiscreteGfx");
            tree.put(&format!("{FW}/attributes/pending_reboot"), "1");
        });
        assert_eq!(
            provider
                .write(&hybrid, &json!("discrete"))
                .unwrap_err()
                .code,
            7
        );
    });
    assert!(!cap(&mut provider, "think-lmi.gpu.mode").writable);
    let boot = Tree::graphics(true);
    let mut readonly = boot.provider(false);
    let discrete = cap(&mut readonly, "think-lmi.gpu.mode");
    assert!(discrete.verified && !discrete.writable);
    readonly.verify_gpu_route(&discrete).unwrap();
    boot.put("sys/class/drm/card1-eDP-1/enabled", "disabled");
    assert_eq!(readonly.verify_gpu_route(&discrete).unwrap_err().code, 12);
}

#[test]
fn gpu_refuses_ambiguous_settings_changed_power_and_active_dgpu_clients() {
    let tree = Tree::graphics(false);
    let mut provider = tree.provider(true);
    let id = "think-lmi.gpu.mode";
    let hybrid = cap(&mut provider, id);
    tree.put("sys/class/power_supply/AC/online", "0");
    assert_eq!(
        provider
            .write(&hybrid, &json!("discrete"))
            .unwrap_err()
            .code,
        6
    );
    tree.put("sys/class/power_supply/AC/online", "1");
    tree.put("dev/dri/card1", "");
    tree.link("proc/11/fd/5", "dev/dri/card1");
    assert_eq!(
        provider
            .write(&hybrid, &json!("discrete"))
            .unwrap_err()
            .code,
        6
    );
    tree.setting(
        "BootDisplayDevice",
        "ExternalDisplay",
        "LCD;ExternalDisplay",
    );
    assert!(!cap(&mut provider, id).verified);
    tree.setting("BootDisplayDevice", "LCD", "LCD;ExternalDisplay");
    tree.setting(
        "GraphicsDevice",
        "SwitchableGfx",
        "SwitchableGfx;DiscreteGfx;Automatic",
    );
    assert!(!cap(&mut provider, id).verified);
    tree.setting(
        "GraphicsDevice",
        "SwitchableGfx",
        "SwitchableGfx;DiscreteGfx",
    );
    tree.put(&format!("{FW}/authentication/Admin/is_enabled"), "1");
    assert!(!cap(&mut provider, id).writable);
}

#[test]
fn missing_firmware_ack_and_stale_privacy_readback_never_report_success() {
    let tree = Tree::graphics(true);
    tree.screen();
    let mut provider = tree.provider(true);
    let discrete = cap(&mut provider, "think-lmi.gpu.mode");
    assert_eq!(
        provider
            .write(&discrete, &json!("hybrid"))
            .unwrap_err()
            .code,
        12
    );
    assert_eq!(
        tree.get(&format!("{FW}/attributes/GraphicsDevice/current_value")),
        "SwitchableGfx\n"
    );
    assert_eq!(tree.get(&format!("{FW}/attributes/pending_reboot")), "0");
    let privacy = cap(&mut provider, "thinkpad_acpi.display_privacy_guard");
    assert_eq!(provider.write(&privacy, &json!(true)).unwrap_err().code, 12);
    assert_eq!(tree.get(&format!("{SCREEN}/hw_state")), "Disabled");
}

#[test]
fn disabled_or_untrusted_interfaces_never_offer_a_write() {
    let tree = Tree::graphics(false);
    tree.setting("FnKeyAsPrimary", "Disable", "Disable;Enable");
    tree.screen();
    tree.link(
        "sys/devices/platform/thinkpad_hwmon/driver",
        "sys/bus/platform/drivers/thinkpad_hwmon",
    );
    tree.fan(4);
    let read = tree.provider(false).probe().unwrap();
    assert!(read.capabilities.iter().all(|cap| !cap.writable));
    tree.put("sys/class/dmi/id/product_family", "Unknown");
    let wrong_machine = tree.provider(true).probe().unwrap();
    assert!(
        !wrong_machine
            .capabilities
            .iter()
            .any(|c| c.id.starts_with("think-lmi") || c.id.starts_with("thinkpad_acpi"))
    );
}

#[test]
fn bios_rechecks_the_driver_node_and_dependent_usb_setting() {
    let tree = Tree::new();
    tree.setting("AlwaysOnUSB", "Enable", "Enable;Disable");
    tree.setting("ChargeInBatteryMode", "Disable", "Enable;Disable");
    let mut provider = tree.provider(true);
    let usb = cap(&mut provider, "think-lmi.ChargeInBatteryMode");
    assert!(usb.writable);
    tree.setting("AlwaysOnUSB", "Disable", "Enable;Disable");
    assert_eq!(provider.write(&usb, &json!("Enable")).unwrap_err().code, 6);
    let current = cap(&mut provider, "think-lmi.AlwaysOnUSB");
    let node = tree
        .root()
        .join(format!("{FW}/attributes/AlwaysOnUSB/current_value"));
    fs::rename(&node, node.with_extension("old")).unwrap();
    fs::write(&node, "Disable").unwrap();
    assert_eq!(
        provider.write(&current, &json!("Enable")).unwrap_err().code,
        6
    );
    assert_eq!(fs::read_to_string(node).unwrap(), "Disable");
}

#[test]
fn discrete_firmware_value_requires_only_one_visible_gpu_after_boot() {
    let tree = Tree::graphics(true);
    tree.card(0, true);
    let mut provider = tree.provider(true);
    let inconsistent = cap(&mut provider, "think-lmi.gpu.mode");
    assert!(!inconsistent.verified && !inconsistent.writable);
    assert!(provider.verify_gpu_route(&inconsistent).is_err());
}

#[test]
fn bios_keeps_one_pointer_enabled_and_rechecks_the_peer_before_writing() {
    for (on, other) in [("Automatic", "Enable"), ("Enable", "Automatic")] {
        let tree = Tree::new();
        let options = format!("{on};Disable");
        tree.setting("TrackPoint", on, &options);
        let mut provider = tree.provider(true);
        let first = cap(&mut provider, "think-lmi.TrackPoint");
        assert!(!first.writable);
        assert_eq!(first.choices, [on]);
        tree.setting("TouchPad", on, &options);
        let before = cap(&mut provider, "think-lmi.TrackPoint");
        assert!(before.writable);
        assert!(provider.write(&before, &json!(other)).is_err());
        tree.setting("TouchPad", "Disable", &options);
        assert_eq!(
            provider.write(&before, &json!("Disable")).unwrap_err().code,
            6
        );
        let last = cap(&mut provider, "think-lmi.TrackPoint");
        assert_eq!(last.current, on);
        assert!(!last.writable);
        let pad = cap(&mut provider, "think-lmi.TouchPad");
        provider.write(&pad, &json!(on)).unwrap();
        let next = cap(&mut provider, "think-lmi.TrackPoint");
        provider.write(&next, &json!("Disable")).unwrap();
        assert!(!cap(&mut provider, "think-lmi.TouchPad").writable);
        tree.setting("TrackPoint", on, "Enable;Automatic;Disable");
        assert!(!cap(&mut provider, "think-lmi.TrackPoint").verified);
        assert!(!cap(&mut provider, "think-lmi.TouchPad").writable);
    }
}
