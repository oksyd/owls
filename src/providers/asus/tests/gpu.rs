use super::*;

const IGPU: &str = "0000:00:02.0";
const DGPU: &str = "0000:01:00.0";
const POWER: &str = "sys/class/power_supply/AC/online";

impl Tree {
    fn drm(&self, index: u8, id: &str, primary: bool) {
        let path = format!("sys/devices/pci0000:00/{id}");
        let (vendor, driver) = if id == IGPU {
            ("0x8086", "i915")
        } else {
            ("0x10de", "nvidia")
        };
        self.put(&format!("{path}/vendor"), vendor);
        self.put(&format!("{path}/device"), "0x1234");
        self.put(&format!("{path}/class"), "0x030000");
        self.put(&format!("{path}/boot_vga"), if primary { "1" } else { "0" });
        self.put(
            &format!("{path}/power/runtime_status"),
            if primary { "active" } else { "suspended" },
        );
        self.link(
            &format!("{path}/driver"),
            &format!("sys/bus/pci/drivers/{driver}"),
        );
        self.link(&format!("sys/bus/pci/devices/{id}"), &path);
        for (node, minor) in [
            (format!("card{index}"), index),
            (format!("renderD{}", 128 + index), 128 + index),
        ] {
            self.link(&format!("sys/class/drm/{node}/device"), &path);
            self.put(
                &format!("sys/class/drm/{node}/dev"),
                &format!("226:{minor}"),
            );
        }
        if primary {
            self.connector(&format!("card{index}-eDP-1"), "connected", "enabled");
        }
    }

    fn connector(&self, name: &str, status: &str, enabled: &str) {
        self.put(&format!("sys/class/drm/{name}/status"), status);
        self.put(&format!("sys/class/drm/{name}/enabled"), enabled);
    }

    fn client(&self, pid: u32, device: &str, name: &str) {
        self.put(&format!("dev/dri/{device}"), "");
        self.link(&format!("proc/{pid}/fd/3"), &format!("dev/dri/{device}"));
        self.put(&format!("proc/{pid}/comm"), name);
    }

    fn graphics(armoury: bool, mode: &str) -> Self {
        let tree = Self::new();
        tree.put("sys/class/dmi/id/bios_version", "GA401.311");
        tree.put("sys/class/dmi/id/board_name", "GA401");
        tree.put("sys/class/power_supply/AC/type", "Mains");
        tree.put(POWER, "1");
        tree.put(
            "proc/self/mountinfo",
            "25 1 0:10 / /proc rw - proc proc rw\n",
        );
        tree.put(
            "proc/devices",
            "Character devices:\n195 nvidia-frontend\n226 drm\n",
        );
        fs::create_dir_all(tree.root().join("proc/1/fd")).unwrap();
        if mode != "discrete" {
            tree.drm(0, IGPU, true);
        }
        if mode != "eco" {
            tree.drm(1, DGPU, mode == "discrete");
        }
        if armoury {
            tree.armoury();
        }
        for (key, value) in [
            ("gpu_mux_mode", if mode == "discrete" { "0" } else { "1" }),
            ("dgpu_disable", if mode == "eco" { "1" } else { "0" }),
            ("egpu_connected", "0"),
            ("egpu_enable", "0"),
        ] {
            if armoury {
                tree.enumeration(key, value, "0;1");
            } else {
                tree.put(&format!("{WMI}/{key}"), value);
            }
        }
        tree
    }
}

fn control(provider: &mut Generic) -> Capability {
    let s = provider.probe().unwrap();
    assert_eq!(
        s.capabilities
            .iter()
            .filter(|c| c.kind == "gpu_switch")
            .count(),
        1
    );
    cap(&s, "gpu_switch").clone()
}

#[test]
fn battery_eco_round_trip_uses_only_verified_firmware_switch() {
    for armoury in [true, false] {
        let tree = Tree::graphics(armoury, "hybrid");
        tree.put(POWER, "0");
        assert_eq!(control(&mut tree.provider(false)).status, Status::ReadOnly);
        let mut provider = tree.provider(true);
        let hybrid = control(&mut provider);
        assert_eq!(hybrid.id, "asus.gpu.mode");
        assert_eq!(hybrid.choices, ["eco", "hybrid", "discrete"]);
        assert_eq!(hybrid.current, "hybrid");
        assert!(hybrid.verified && hybrid.writable && !hybrid.reboot);
        assert_eq!(
            provider
                .check_gpu(&hybrid, &json!("discrete"))
                .unwrap_err()
                .code,
            6
        );
        assert_eq!(
            provider
                .check_gpu(&hybrid, &json!("auto"))
                .unwrap_err()
                .code,
            2
        );
        provider.check_gpu(&hybrid, &json!("eco")).unwrap();
        let path = if armoury {
            format!("{FW}/attributes/dgpu_disable/current_value")
        } else {
            format!("{WMI}/dgpu_disable")
        };
        assert_eq!(fs::read_to_string(tree.root().join(&path)).unwrap(), "0");
        provider.write(&hybrid, &json!("eco")).unwrap();
        assert_eq!(fs::read_to_string(tree.root().join(&path)).unwrap(), "1\n");
        let eco = control(&mut provider);
        assert_eq!(eco.current, "eco");
        provider.write(&eco, &json!("hybrid")).unwrap();
        assert_eq!(control(&mut provider).current, "hybrid");
    }
}

#[test]
fn mux_acceptance_is_pending_and_never_disables_a_display_owner() {
    for armoury in [true, false] {
        let tree = Tree::graphics(armoury, "hybrid");
        let mut provider = tree.provider(true);
        let hybrid = control(&mut provider);
        provider.check_gpu(&hybrid, &json!("discrete")).unwrap();
        assert_eq!(
            provider
                .write(&hybrid, &json!("discrete"))
                .unwrap_err()
                .code,
            7
        );
        // Even absent a journal, a stale boot owner conflicts with next-boot state.
        assert!(!control(&mut tree.provider(true)).writable);
        let discrete = Tree::graphics(armoury, "discrete");
        discrete.client(71, "card1", "desktop");
        let mut provider = discrete.provider(true);
        let only = control(&mut provider);
        assert_eq!(only.current, "discrete");
        assert!(only.verified);
        assert_eq!(provider.write(&only, &json!("eco")).unwrap_err().code, 6);
        assert_eq!(provider.write(&only, &json!("hybrid")).unwrap_err().code, 7);
    }
}

#[test]
fn recheck_blocks_external_hotplug_power_loss_egpu_and_busy_gpu() {
    let tree = Tree::graphics(true, "hybrid");
    let mut provider = tree.provider(true);
    let hybrid = control(&mut provider);
    provider.check_gpu(&hybrid, &json!("eco")).unwrap();
    tree.connector("card1-HDMI-A-1", "connected", "disabled");
    assert_eq!(provider.write(&hybrid, &json!("eco")).unwrap_err().code, 6);
    tree.connector("card1-HDMI-A-1", "disconnected", "disabled");
    tree.put(POWER, "unknown");
    assert_eq!(provider.write(&hybrid, &json!("eco")).unwrap_err().code, 6);
    tree.put(POWER, "1");
    tree.enumeration("egpu_connected", "1", "0;1");
    assert_eq!(provider.write(&hybrid, &json!("eco")).unwrap_err().code, 6);
    assert_eq!(control(&mut tree.provider(true)).status, Status::Conflict);
    tree.enumeration("egpu_connected", "0", "0;1");
    tree.client(4, "card0", "/sensitive/path");
    provider.check_gpu(&hybrid, &json!("eco")).unwrap();
    tree.client(42, "renderD129", "worker");
    let clients = provider.gpu_processes().unwrap();
    assert_eq!(clients[0], json!({"pid":4,"name":"","device":IGPU}));
    assert_eq!(clients[1], json!({"pid":42,"name":"worker","device":DGPU}));
    for mode in ["eco", "discrete"] {
        assert_eq!(provider.write(&hybrid, &json!(mode)).unwrap_err().code, 6);
    }
    assert_eq!(control(&mut provider).current, "hybrid");
}

#[test]
fn blind_process_scan_unknown_display_and_sole_gpu_are_rejected() {
    let tree = Tree::graphics(false, "hybrid");
    let mut provider = tree.provider(true);
    let hybrid = control(&mut provider);
    tree.put(
        "proc/self/mountinfo",
        "25 1 0:10 / /proc rw - proc proc rw,hidepid=2",
    );
    assert_eq!(
        provider.check_gpu(&hybrid, &json!("eco")).unwrap_err().code,
        6
    );
    assert_eq!(provider.gpu_processes().unwrap_err().code, 6);
    tree.put("proc/self/mountinfo", "25 1 0:10 / /proc rw - proc proc rw");
    tree.connector("card0-eDP-1", "unknown", "enabled");
    assert_eq!(provider.write(&hybrid, &json!("eco")).unwrap_err().code, 6);
    tree.connector("card0-eDP-1", "connected", "enabled");
    tree.put(
        &format!("sys/bus/pci/devices/{DGPU}/power/runtime_status"),
        "active",
    );
    assert_eq!(provider.write(&hybrid, &json!("eco")).unwrap_err().code, 6);
    tree.put(
        &format!("sys/bus/pci/devices/{DGPU}/removable"),
        "removable",
    );
    assert!(!control(&mut provider).writable);
    let only = Tree::graphics(false, "eco");
    only.put(&format!("{WMI}/dgpu_disable"), "0");
    assert!(!control(&mut only.provider(true)).writable);
}

#[test]
fn malformed_channels_pending_and_device_replacement_block_after_probe() {
    let tree = Tree::graphics(true, "hybrid");
    let mut provider = tree.provider(true);
    let hybrid = control(&mut provider);
    tree.put("sys/class/dmi/id/bios_version", "GA401.312");
    assert_eq!(provider.write(&hybrid, &json!("eco")).unwrap_err().code, 6);
    tree.put("sys/class/dmi/id/bios_version", "GA401.311");
    tree.put(&format!("{FW}/attributes/pending_reboot"), "1");
    assert_eq!(
        provider
            .write(&hybrid, &json!("discrete"))
            .unwrap_err()
            .code,
        6
    );
    assert_eq!(control(&mut tree.provider(true)).status, Status::Conflict);
    tree.put(&format!("{FW}/attributes/pending_reboot"), "0");
    tree.enumeration("gpu_mux_mode", "1", "0;1;2");
    assert!(!control(&mut provider).writable);
    tree.enumeration("gpu_mux_mode", "0", "0;1");
    tree.enumeration("dgpu_disable", "1", "0;1");
    let contradictory = control(&mut provider);
    assert!(!contradictory.writable && !contradictory.readable);
}

#[test]
fn muxless_and_eco_boots_expose_only_supported_modes() {
    let tree = Tree::graphics(false, "eco");
    fs::remove_file(tree.root().join(format!("{WMI}/gpu_mux_mode"))).unwrap();
    let mut provider = tree.provider(true);
    let eco = control(&mut provider);
    assert_eq!(eco.choices, ["eco", "hybrid"]);
    assert_eq!(eco.current, "eco");
    provider.check_gpu(&eco, &json!("hybrid")).unwrap();
    assert_eq!(
        provider.write(&eco, &json!("discrete")).unwrap_err().code,
        2
    );
}

#[test]
fn restart_verification_requires_the_reported_internal_route_even_in_read_only_mode() {
    for (mode, card) in [("hybrid", 0), ("discrete", 1)] {
        let tree = Tree::graphics(true, mode);
        let mut provider = tree.provider(false);
        let cap = control(&mut provider);
        assert_eq!(cap.status, Status::ReadOnly);
        tree.put("proc/self/mountinfo", "unreadable");
        provider.verify_gpu_route(&cap).unwrap();
        tree.connector(&format!("card{card}-eDP-1"), "connected", "disabled");
        assert_eq!(provider.verify_gpu_route(&cap).unwrap_err().code, 12);
        tree.connector(&format!("card{card}-eDP-1"), "connected", "enabled");
        tree.put(&format!("{FW}/attributes/pending_reboot"), "1");
        assert!(provider.verify_gpu_route(&cap).is_err());
    }
}

#[test]
fn no_late_write_on_expired_preflight_and_no_pending_ack_for_invalid_readback() {
    let tree = Tree::graphics(false, "hybrid");
    let linux = Linux::from_root(tree.root());
    let interfaces = Interfaces::new(&linux);
    let switch = crate::hal::linux::asus::gpu::Switch::probe(
        &interfaces,
        &interfaces.attributes(false).collect::<Vec<_>>(),
        Some(true),
    )
    .unwrap();
    let early = Instant::now() - std::time::Duration::from_secs(3);
    let error = switch.request(&linux, "discrete", true, early).unwrap_err();
    assert!(matches!(
        error,
        crate::hal::linux::asus::gpu::Error::Conflict(_)
    ));
    let mux = format!("{WMI}/gpu_mux_mode");
    assert_eq!(fs::read_to_string(tree.root().join(&mux)).unwrap(), "1");
    // A regular fixture file retains the third byte, simulating a malformed
    // driver response to a single accepted sysfs write.
    tree.put(&mux, "001");
    let mut provider = tree.provider(true);
    let hybrid = control(&mut provider);
    assert_eq!(
        provider
            .write(&hybrid, &json!("discrete"))
            .unwrap_err()
            .code,
        12
    );
    assert_eq!(fs::read_to_string(tree.root().join(&mux)).unwrap(), "0\n1");
}

#[test]
fn new_unbound_display_device_or_replaced_controller_cancels_a_preview() {
    let tree = Tree::graphics(false, "hybrid");
    let mut provider = tree.provider(true);
    let hybrid = control(&mut provider);
    provider.check_gpu(&hybrid, &json!("eco")).unwrap();
    tree.put(POWER, "0");
    assert_eq!(provider.write(&hybrid, &json!("eco")).unwrap_err().code, 6);
    tree.put(POWER, "1");
    let replacement = tree.root().join(format!("{WMI}/dgpu_disable"));
    fs::rename(&replacement, replacement.with_extension("old")).unwrap();
    fs::write(&replacement, "0").unwrap();
    assert_eq!(provider.write(&hybrid, &json!("eco")).unwrap_err().code, 6);
    let fresh = control(&mut provider);
    tree.put("sys/bus/pci/devices/0000:04:00.0/class", "0x030000");
    assert_eq!(provider.write(&fresh, &json!("eco")).unwrap_err().code, 6);
    assert_eq!(fs::read_to_string(replacement).unwrap(), "0");
}

#[test]
fn process_display_limit_does_not_hide_an_active_nvidia_client() {
    let tree = Tree::graphics(true, "hybrid");
    let mut provider = tree.provider(true);
    let hybrid = control(&mut provider);
    for pid in 10..=137 {
        tree.client(pid, "card0", "desktop");
    }
    tree.put("dev/nvidiactl", "");
    tree.link("proc/200/fd/4", "dev/nvidiactl");
    assert_eq!(
        provider.gpu_processes().unwrap().as_array().unwrap().len(),
        128
    );
    assert_eq!(provider.write(&hybrid, &json!("eco")).unwrap_err().code, 6);
    assert_eq!(control(&mut provider).current, "hybrid");
}
