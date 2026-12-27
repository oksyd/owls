//! ASUS notebook firmware controls with explicit kernel ABI mappings.
//! Configuration values are never presented as sampled temperatures or power.
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::linux::{
        Linux,
        asus::{Attribute, Interfaces, fan::Fans, gpu, rgb::Keyboard},
    },
};
use serde_json::{Value, json};
use std::{io::ErrorKind, time::Instant};

pub(crate) struct Control {
    pub(crate) capability: Capability,
    channel: Channel,
    machine: [String; 4],
}

enum Channel {
    Setting(Attribute),
    Graphics(Box<gpu::Switch>),
    Fans(Fans),
    Keyboard(Keyboard),
}

impl Control {
    pub(crate) fn write(&self, kernel: &Linux, value: &Value) -> Result<(), Failure> {
        self.request(kernel, value, true)
    }

    pub(crate) fn check_gpu(&self, kernel: &Linux, value: &Value) -> Result<(), Failure> {
        self.request(kernel, value, false)
    }

    fn check_identity(&self, kernel: &Linux) -> Result<(), Failure> {
        let id = kernel.identity();
        let machine = [id.vendor, id.model, id.board_model, id.bios].map(Option::unwrap_or_default);
        if self.machine != machine {
            return Err(Failure::new(6, "ASUS device identity changed"));
        }
        Ok(())
    }

    pub(crate) fn verify_gpu_route(&self, kernel: &Linux) -> Result<(), Failure> {
        self.check_identity(kernel)?;
        if self.capability.verified
            && let Channel::Graphics(switch) = &self.channel
            && switch.verified_route(kernel)
        {
            Ok(())
        } else {
            Err(Failure::new(
                12,
                "Cannot verify the active ASUS internal display route",
            ))
        }
    }

    fn request(&self, kernel: &Linux, value: &Value, write: bool) -> Result<(), Failure> {
        let start = Instant::now();
        if !self.capability.writable || self.capability.status != Status::Available {
            return Err(Failure::new(3, "ASUS setting is read-only"));
        }
        self.check_identity(kernel)?;
        let attribute = match &self.channel {
            Channel::Keyboard(keyboard) if write => {
                let rgb = value
                    .as_str()
                    .and_then(Keyboard::parse)
                    .ok_or_else(|| Failure::new(2, "Invalid ASUS setting value"))?;
                return keyboard.apply(kernel, rgb).map_err(control_error);
            }
            Channel::Fans(bank) if write => {
                return match value.as_str() {
                    Some("auto") => bank.restore(kernel).map_err(control_error),
                    Some("custom") if bank.can_activate() => {
                        bank.activate(kernel).map_err(control_error)
                    }
                    _ => Err(Failure::new(2, "Invalid ASUS setting value")),
                };
            }
            Channel::Graphics(switch) => {
                let desired = value
                    .as_str()
                    .filter(|v| self.capability.choices.iter().any(|choice| choice == v))
                    .ok_or_else(|| Failure::new(2, "Unknown ASUS graphics mode"))?;
                return switch
                    .request(kernel, desired, write, start)
                    .map_err(|err| match err {
                        gpu::Error::Denied => {
                            Failure::new(4, "Access to ASUS graphics control was denied")
                        }
                        gpu::Error::Conflict(message) => Failure::new(6, message),
                        gpu::Error::Write => Failure::new(8, "ASUS graphics control write failed"),
                        gpu::Error::Readback => Failure::new(
                            12,
                            "Unable to verify ASUS graphics state after the change",
                        ),
                        gpu::Error::Pending => {
                            Failure::new(7, "ASUS MUX change accepted. Restart to activate it")
                        }
                    });
            }
            Channel::Setting(attr) if write => attr,
            _ => return Err(Failure::new(3, "Not a graphics control")),
        };
        let target = if attribute.name == "mini_led_mode" || attribute.tunable() {
            value.as_u64().and_then(|n| u32::try_from(n).ok())
        } else {
            value.as_bool().map(u32::from)
        }
        .filter(|&n| attribute.accepts(n))
        .ok_or_else(|| Failure::new(2, "Invalid ASUS setting value"))?;
        attribute.apply(kernel, target).map_err(control_error)
    }
}

fn control_error(err: std::io::Error) -> Failure {
    match err.kind() {
        ErrorKind::PermissionDenied => Failure::new(4, "ASUS control access denied"),
        ErrorKind::WouldBlock => Failure::new(6, "ASUS control changed since probe"),
        ErrorKind::InvalidData => Failure::new(12, "ASUS control readback failed"),
        _ => Failure::new(8, "ASUS control write failed"),
    }
}

fn rog_notebook(state: &Snapshot) -> bool {
    crate::providers::generic::is_rog_notebook(state)
        && !state.motherboard.model.is_empty()
        && !state.motherboard.bios.is_empty()
}

fn graphics(switch: &gpu::Switch, state: &Snapshot, enabled: bool) -> Capability {
    let verified = rog_notebook(state) && switch.verified();
    let status = if switch.blocked() {
        Status::Conflict
    } else if !verified {
        Status::Unverified
    } else if !enabled {
        Status::ReadOnly
    } else if !switch.writable() {
        Status::PermissionDenied
    } else {
        Status::Available
    };
    let condition = match status {
        Status::Conflict => "Check for a pending firmware restart or an external GPU.",
        Status::Unverified => {
            "ROG notebook, graphics driver or firmware identity could not be verified."
        }
        _ => {
            "Requires an active internal panel and no external displays. Close discrete GPU applications before leaving Hybrid. MUX changes require external power and a restart."
        }
    };
    Capability {
        id: "asus.gpu.mode".into(),
        kind: "gpu_switch".into(),
        device: "system".into(),
        source: "sysfs".into(),
        controller: switch.controller().into(),
        current: json!(switch.mode()),
        choices: switch.modes(),
        verified,
        status,
        readable: switch.mode().is_some(),
        writable: status == Status::Available,
        condition: condition.into(),
        updated_at: state.timestamp,
        ..Default::default()
    }
}

fn bool_value(value: Option<u32>) -> Value {
    match value {
        Some(0) => json!(false),
        Some(1) => json!(true),
        _ => Value::Null,
    }
}

fn capability(attr: &Attribute, enabled: bool, timestamp: u64) -> Capability {
    let name = attr.name;
    let (device, kind) = match name {
        "panel_overdrive" => ("internal", "display_panel_overdrive"),
        "screen_auto_brightness" => ("internal", "display_auto_brightness"),
        "mini_led_mode" => ("internal", "display_mini_led"),
        "panel_hd_mode" => ("internal", "display_hd_mode"),
        "gpu_mux_mode" => ("system", "gpu_mux"),
        "dgpu_disable" => ("system", "gpu_dgpu_disable"),
        "dgpu_power_state" => ("system", "gpu_dgpu_power_state"),
        "egpu_enable" => ("system", "gpu_egpu_enable"),
        "egpu_connected" => ("system", "gpu_egpu_connected"),
        "charge_mode" | "boot_sound" | "mcu_powersave" | "lid_resume" => ("system", name),
        "lightbar" => ("lightbar", "rgb_lightbar"),
        "fan_boost_mode" => ("system", "fan_boost_mode"),
        "nv_temp_target" => (name, "gpu_temperature_target"),
        n if n.starts_with("nv_") => (name, "gpu_power_limit"),
        n if n.starts_with("ppt_") => (name, "cpu_power_limit"),
        _ => (name, "firmware"),
    };
    let current = match name {
        "gpu_mux_mode" => match attr.current {
            Some(0) => json!("discrete"),
            Some(1) => json!("hybrid"),
            _ => Value::Null,
        },
        "mini_led_mode" => json!(attr.current.filter(|&v| v <= 2)),
        "charge_mode" => json!(attr.current.filter(|v| *v <= 3)),
        "egpu_enable" | "fan_boost_mode" => json!(attr.current),
        n if n.starts_with("ppt_") || n.starts_with("nv_") => json!(attr.current),
        _ => bool_value(attr.current),
    };
    let configurable = attr.supports_write();
    let status = if attr.denied {
        Status::PermissionDenied
    } else if current.is_null() {
        Status::Unavailable
    } else if configurable && !attr.trusted {
        Status::Unverified
    } else if !enabled || !configurable {
        Status::ReadOnly
    } else if !attr.permitted {
        Status::PermissionDenied
    } else {
        Status::Available
    };
    let reboot = matches!(name, "gpu_mux_mode" | "panel_hd_mode");
    let unit = match kind {
        "cpu_power_limit" | "gpu_power_limit" => "W",
        "gpu_temperature_target" => "°C",
        _ => "",
    };
    // AC/DC tunables acknowledge a driver profile setting, never measured power.
    let cached = !unit.is_empty() && name != "nv_base_tgp" && !attr.tunable();
    let condition = if attr.unreliable_readback {
        "Mini LED readback is unreliable on older asus-armoury drivers. Requires stable Linux 7.0.11 or newer."
    } else if attr.tunable() && !attr.trusted {
        "Check the ROG identity, power source, driver limits and pending reboot."
    } else if attr.tunable() {
        "Driver power profile setting. Actual hardware limits are not measured."
    } else if cached {
        "Driver-reported setting only. Hardware readback unavailable."
    } else if matches!(name, "gpu_mux_mode" | "dgpu_disable" | "egpu_enable") {
        "Firmware state only. Display routing and application ownership are unverified."
    } else if name == "dgpu_power_state" {
        "Firmware dGPU power state. True means D0 active, false means D3 cold."
    } else if name == "charge_mode" {
        "Charger mode reported by firmware. This is not a battery charge limit."
    } else if name == "panel_hd_mode" {
        "Firmware reports Full HD when enabled, UHD when disabled. Display routing is unverified."
    } else if status == Status::Unverified {
        "Check the notebook identity, driver choices, pending reboot and active LED trigger."
    } else if name == "boot_sound" {
        "Play the firmware POST sound at startup."
    } else if name == "mcu_powersave" {
        "Enable power saving on the embedded microcontroller."
    } else if name == "lid_resume" {
        "Resume the notebook when the lid opens."
    } else {
        ""
    };
    let choices = match kind {
        "gpu_mux" => vec!["discrete".to_owned(), "hybrid".to_owned()],
        "display_mini_led" | "gpu_egpu_enable" => attr.choices.iter().map(u32::to_string).collect(),
        _ => vec![],
    };
    Capability {
        id: format!("asus.{name}"),
        kind: kind.into(),
        device: device.into(),
        controller: attr.source.into(),
        source: "sysfs".into(),
        status,
        readable: !current.is_null(),
        writable: status == Status::Available,
        verified: !current.is_null() && !cached && (!configurable || attr.trusted),
        current,
        choices,
        choice_labels: Default::default(),
        charge_restore: None,
        default: json!(attr.default),
        unit: unit.into(),
        min: attr.limits.map(|r| r.0.into()),
        max: attr.limits.map(|r| r.1.into()),
        step: attr.limits.map(|r| r.2.into()),
        condition: condition.into(),
        persistence: match name {
            "boot_sound" | "mcu_powersave" | "lid_resume" => "unknown",
            _ if reboot => "pending_reboot",
            _ => "runtime",
        }
        .into(),
        reboot,
        restorable: status == Status::Available,
        updated_at: timestamp,
    }
}

fn register(state: &mut Snapshot, cap: Capability) {
    if !state.controllers.contains(&cap.controller) {
        state.controllers.push(cap.controller.clone());
    }
    state.capabilities.push(cap);
}

fn fans(
    interfaces: &Interfaces<'_>,
    state: &mut Snapshot,
    enabled: bool,
    machine: [String; 4],
) -> Option<Control> {
    // Only remap tachometers that generic hwmon actually observed.
    const FANS: [&str; 3] = ["cpu-fan", "gpu-fan", "aux-fan"];
    for sensor in &mut state.sensors {
        if sensor.kind != "fan" || sensor.source != "asus@asus-nb-wmi" {
            continue;
        }
        if let Some(index) = sensor
            .id
            .strip_prefix("asus@asus-nb-wmi.fan")
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|n| (1..=3).contains(n))
        {
            sensor.device = FANS[index - 1].into();
            sensor.name = ["CPU fan", "GPU fan", "Center fan"][index - 1].into();
        }
    }
    let bank = Fans::probe(interfaces)?;
    for curve in &bank.curves {
        let device = FANS[curve.index - 1];
        let mode = match curve.enable {
            Some(1) => json!("custom"),
            Some(2) => json!("auto"),
            _ => Value::Null,
        };
        let points = curve.points.as_ref().map(|pairs| {
            pairs
                .iter()
                .map(|(t, pwm)| json!({"temperature_celsius":t,"pwm":pwm}))
                .collect::<Vec<_>>()
        });
        for (kind, current) in [("fan_curve", mode), ("fan_curve_points", json!(points))] {
            register(
                state,
                Capability {
                    id: format!("asus.{device}.{kind}"),
                    device: device.into(),
                    kind: kind.into(),
                    source: "sysfs".into(),
                    controller: "asus_custom_fan_curve".into(),
                    readable: !current.is_null(),
                    status: if current.is_null() {
                        Status::Unavailable
                    } else {
                        Status::ReadOnly
                    },
                    current,
                    updated_at: state.timestamp,
                    condition: "Driver curve buffer, PWM 0–255. Independent failsafe unverified."
                        .into(),
                    ..Default::default()
                },
            );
        }
    }
    let verified = bank.verified && rog_notebook(state);
    let activate = bank.can_activate();
    let status = if !verified {
        Status::Unverified
    } else if !enabled || (!activate && bank.mode() != Some("custom")) {
        Status::ReadOnly
    } else if !bank.permitted {
        Status::PermissionDenied
    } else {
        Status::Available
    };
    let cap = Capability {
        id: "asus.system.fan_mode".into(),
        device: "system".into(),
        kind: "fan_mode".into(),
        source: "hwmon".into(),
        controller: "asus_custom_fan_curve".into(),
        readable: bank.mode().is_some(),
        current: json!(bank.mode()),
        status,
        verified,
        writable: status == Status::Available,
        choices: if activate { vec!["custom".into()] } else { vec!["auto".into()] },
        updated_at: state.timestamp,
        condition: if activate {
            "Apply all stored ASUS fan curves. Restoring automatic cooling preserves the curves."
        } else if verified {
            "Restore firmware control of all ASUS fans. Preserve stored curves. Readback reports driver mode."
        } else {
            "Check the ROG thermal profile, curve channels and independent fan overrides."
        }.into(),
        persistence: "runtime".into(),
        ..Default::default()
    };
    register(state, cap.clone());
    cap.writable.then_some(Control {
        capability: cap,
        channel: Channel::Fans(bank),
        machine,
    })
}

pub(crate) fn probe(kernel: &Linux, state: &mut Snapshot, enabled: bool) -> Vec<Control> {
    let vendor = state
        .device
        .vendor
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if !matches!(vendor.as_str(), "asus" | "asustek computer inc") {
        return Vec::new();
    }
    let interfaces = Interfaces::new(kernel);
    let gpu_active = state
        .gpu
        .iter()
        .any(|g| g.vendor == "NVIDIA" && g.state == "active")
        && state
            .gpu
            .iter()
            .filter(|g| g.vendor == "NVIDIA")
            .all(|g| g.state == "active");
    let mut controls = Vec::new();
    let attrs = interfaces.attributes(gpu_active).collect::<Vec<_>>();
    let machine = [
        state.device.vendor.clone(),
        state.device.model.clone(),
        state.motherboard.model.clone(),
        state.motherboard.bios.clone(),
    ];
    if let Some(switch) = gpu::Switch::probe(&interfaces, &attrs, state.ac_connected) {
        let cap = graphics(&switch, state, enabled);
        if cap.verified {
            controls.push(Control {
                capability: cap.clone(),
                channel: Channel::Graphics(Box::new(switch)),
                machine: machine.clone(),
            });
        }
        register(state, cap);
    }
    for mut attr in attrs {
        if (attr.tunable() || matches!(attr.name, "boot_sound" | "mcu_powersave" | "lid_resume"))
            && !rog_notebook(state)
        {
            attr.trusted = false;
        }
        let cap = capability(&attr, enabled, state.timestamp);
        if cap.writable {
            controls.push(Control {
                capability: cap.clone(),
                channel: Channel::Setting(attr),
                machine: machine.clone(),
            });
        }
        register(state, cap);
    }
    if let Some(pending) = interfaces.pending_reboot() {
        register(
            state,
            Capability {
                id: "asus.pending_reboot".into(),
                kind: "firmware_pending_reboot".into(),
                device: "system".into(),
                controller: "asus-armoury".into(),
                source: "sysfs".into(),
                current: json!(pending),
                readable: true,
                status: Status::ReadOnly,
                verified: true,
                updated_at: state.timestamp,
                ..Default::default()
            },
        );
    }
    // A write-only WMI mode file can exist with a white keyboard. Only
    // explicit multicolor LED channels override the board restriction.
    let brightness_only = crate::hal::m16_keyboard_rgb(&state.motherboard.model) == Some(false);
    if let Some(keyboard) = Keyboard::probe(&interfaces)
        && (!brightness_only || keyboard.color().is_some())
    {
        let color = keyboard.color();
        let readable = color.is_some();
        let verified = keyboard.idle && rog_notebook(state);
        let status = if !verified {
            Status::Unverified
        } else if !enabled {
            Status::ReadOnly
        } else if !keyboard.permitted {
            Status::PermissionDenied
        } else {
            Status::Available
        };
        let cap = Capability {
            id: "asus.rgb_color".into(),
            device: "keyboard".into(),
            kind: "rgb_color".into(),
            source: "sysfs".into(),
            controller: if readable {
                "asus::kbd_backlight"
            } else {
                "asus-nb-wmi"
            }
            .into(),
            current: json!(color),
            readable,
            verified,
            writable: status == Status::Available,
            restorable: readable && status == Status::Available,
            status,
            persistence: if readable { "runtime" } else { "command" }.into(),
            updated_at: state.timestamp,
            condition: if readable {
                "Keyboard color follows the LED driver's RGB channel order."
            } else {
                "Keyboard RGB is write-only. Cannot verify or restore its state."
            }
            .into(),
            ..Default::default()
        };
        if cap.writable {
            controls.push(Control {
                capability: cap.clone(),
                channel: Channel::Keyboard(keyboard),
                machine: machine.clone(),
            });
        }
        register(state, cap);
    } else if !brightness_only && interfaces.keyboard_rgb() {
        // kbd_rgb_mode/state are write-only, with no way to restore their values.
        register(
            state,
            Capability {
                id: "asus.keyboard.rgb".into(),
                device: "keyboard".into(),
                kind: "rgb_lighting".into(),
                source: "sysfs".into(),
                controller: "asus-nb-wmi".into(),
                status: Status::Unverified,
                condition: "Keyboard RGB is write-only. Cannot verify or restore its state.".into(),
                updated_at: state.timestamp,
                ..Default::default()
            },
        );
    }
    if interfaces.wmi_present()
        && let Some(control) = fans(&interfaces, state, enabled, machine)
    {
        controls.push(control);
    }
    controls
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{core::Provider, providers::generic::Generic};
    use std::{fs, os::unix::fs::symlink, path::Path};

    const WMI: &str = "sys/devices/platform/asus-nb-wmi";
    const FW: &str = "sys/devices/virtual/firmware-attributes/asus-armoury";
    struct Tree(tempfile::TempDir);

    mod fan;
    mod gpu;
    mod system;

    impl Tree {
        fn new() -> Self {
            let tree = Self(tempfile::tempdir().unwrap());
            tree.put("sys/class/dmi/id/sys_vendor", "ASUSTeK COMPUTER INC.");
            tree.put("sys/class/dmi/id/product_name", "ROG Zephyrus");
            tree.put("sys/class/dmi/id/chassis_type", "10");
            tree.link(
                &format!("{WMI}/driver"),
                "sys/bus/platform/drivers/asus-nb-wmi",
            );
            tree
        }

        fn root(&self) -> &Path {
            self.0.path()
        }

        fn notebook() -> Self {
            let tree = Self::new();
            tree.put("sys/class/dmi/id/bios_version", "GA401.311");
            tree.put("sys/class/dmi/id/board_name", "GA401");
            tree
        }

        fn put(&self, path: &str, value: &str) {
            let file = self.root().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, value).unwrap();
        }

        fn link(&self, path: &str, target: &str) {
            let file = self.root().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            symlink(self.root().join(target), file).unwrap();
        }

        fn armoury(&self) {
            self.put(&format!("{FW}/attributes/pending_reboot"), "0");
            self.link("sys/class/firmware-attributes/asus-armoury", FW);
        }

        fn enumeration(&self, name: &str, value: &str, choices: &str) {
            let dir = format!("{FW}/attributes/{name}");
            self.put(&format!("{dir}/current_value"), value);
            self.put(&format!("{dir}/type"), "enumeration");
            self.put(&format!("{dir}/possible_values"), choices);
        }

        fn provider(&self, enabled: bool) -> Generic {
            Generic::from_kernel(Linux::from_root(self.root()), enabled)
        }
    }

    fn cap<'a>(s: &'a Snapshot, kind: &str) -> &'a Capability {
        s.capabilities.iter().find(|c| c.kind == kind).unwrap()
    }

    fn prepare(state: &Snapshot, kind: &str, value: Value) -> Result<Value, Failure> {
        let requested = crate::core::Change {
            kind: kind.into(),
            device: Some(cap(state, kind).device.clone()),
            value,
        };
        crate::core::safety::prepare(state, &requested).map(|op| op.desired())
    }

    #[test]
    fn armoury_is_preferred_and_only_verified_panel_choices_are_restorable() {
        let tree = Tree::new();
        tree.armoury();
        tree.put(&format!("{WMI}/panel_od"), "0");
        tree.enumeration("panel_overdrive", "1", "0;1");
        tree.enumeration("screen_auto_brightness", "1", "0;1");
        tree.enumeration("mini_led_mode", "0", "0;1;2");
        tree.put("proc/sys/kernel/osrelease", "7.0.10");
        let old = tree.provider(true).probe().unwrap();
        let broken = cap(&old, "display_mini_led");
        assert_eq!(broken.status, Status::Unverified);
        assert!(!broken.restorable && !broken.writable && !broken.verified);
        tree.put("proc/sys/kernel/osrelease", "7.0.11");
        let readonly = tree.provider(false).probe().unwrap();
        assert_eq!(
            cap(&readonly, "display_panel_overdrive").status,
            Status::ReadOnly
        );
        let mut provider = tree.provider(true);
        let s = provider.probe().unwrap();
        assert_eq!(
            s.capabilities
                .iter()
                .filter(|c| c.kind == "display_panel_overdrive")
                .count(),
            1
        );
        let od = cap(&s, "display_panel_overdrive");
        assert_eq!(od.current, true);
        assert_eq!(od.controller, "asus-armoury");
        assert!(od.restorable);
        let mini = cap(&s, "display_mini_led");
        assert_eq!(mini.choices, ["0", "1", "2"]);
        assert_eq!(provider.write(mini, &json!(3)).unwrap_err().code, 2);
        provider.write(mini, &json!(2)).unwrap();
        provider.write(od, &json!(false)).unwrap();
        provider
            .write(cap(&s, "display_auto_brightness"), &json!(false))
            .unwrap();
        let updated = provider.probe().unwrap();
        assert_eq!(cap(&updated, "display_mini_led").current, 2);
        assert_eq!(cap(&updated, "display_auto_brightness").current, false);
        assert_eq!(cap(&updated, "display_panel_overdrive").current, false);
        provider
            .write(cap(&updated, "display_mini_led"), &mini.current)
            .unwrap();
        assert_eq!(
            cap(&provider.probe().unwrap(), "display_mini_led").current,
            0
        );
        assert_eq!(
            fs::read_to_string(tree.root().join(format!("{WMI}/panel_od"))).unwrap(),
            "0"
        );
    }

    #[test]
    fn legacy_wmi_rejects_replacement_and_mismatched_identity() {
        let tree = Tree::new();
        tree.put(&format!("{WMI}/mini_led_mode"), "0");
        tree.put(&format!("{WMI}/available_mini_led_mode"), "0 1");
        tree.put(&format!("{WMI}/panel_od"), "0");
        let mut provider = tree.provider(true);
        let s = provider.probe().unwrap();
        let mini = cap(&s, "display_mini_led");
        assert_eq!(provider.write(mini, &json!(2)).unwrap_err().code, 2);
        provider.write(mini, &json!(1)).unwrap();
        let path = tree.root().join(format!("{WMI}/panel_od"));
        fs::rename(&path, path.with_extension("old")).unwrap();
        fs::write(&path, "0").unwrap();
        assert_eq!(
            provider
                .write(cap(&s, "display_panel_overdrive"), &json!(true))
                .unwrap_err()
                .code,
            6
        );
        let fresh = provider.probe().unwrap();
        tree.put("sys/class/dmi/id/sys_vendor", "Another vendor");
        assert_eq!(
            provider
                .write(cap(&fresh, "display_panel_overdrive"), &json!(true))
                .unwrap_err()
                .code,
            6
        );
        assert!(
            !provider
                .probe()
                .unwrap()
                .capabilities
                .iter()
                .any(|c| c.id.starts_with("asus."))
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "0");
    }

    #[test]
    fn invalid_or_pending_channels_cannot_fall_back_to_a_writable_alias() {
        let tree = Tree::new();
        tree.armoury();
        tree.put(&format!("{WMI}/panel_od"), "1");
        tree.enumeration("panel_overdrive", "0", "0;1;bogus");
        tree.enumeration("unknown", "0", "0;1");
        let mut provider = tree.provider(true);
        let s = provider.probe().unwrap();
        assert_eq!(
            cap(&s, "display_panel_overdrive").status,
            Status::Unverified
        );
        assert!(!s.capabilities.iter().any(|c| c.id == "asus.unknown"));
        tree.enumeration("panel_overdrive", "0", "0;1");
        let fresh = provider.probe().unwrap();
        tree.put(&format!("{FW}/attributes/pending_reboot"), "1");
        assert_eq!(
            provider
                .write(cap(&fresh, "display_panel_overdrive"), &json!(true))
                .unwrap_err()
                .code,
            6
        );
        assert!(!cap(&provider.probe().unwrap(), "display_panel_overdrive").writable);
    }

    #[test]
    fn power_cache_and_mux_are_read_only_and_sleeping_gpus_are_not_sampled() {
        let tree = Tree::new();
        tree.armoury();
        tree.enumeration("gpu_mux_mode", "1", "0;1");
        tree.enumeration("dgpu_disable", "0", "0;1");
        tree.enumeration("egpu_enable", "3", "0;1;2;3");
        for (key, value) in [
            ("type", "integer"),
            ("current_value", "35"),
            ("min_value", "15"),
            ("max_value", "65"),
            ("default_value", "45"),
            ("scalar_increment", "1"),
        ] {
            tree.put(&format!("{FW}/attributes/ppt_pl1_spl/{key}"), value);
        }
        tree.put(&format!("{FW}/attributes/nv_tgp/current_value"), "17");
        tree.put("sys/class/drm/card0/device/vendor", "0x10de");
        tree.put(
            "sys/class/drm/card0/device/power/runtime_status",
            "suspended",
        );
        let mut provider = tree.provider(true);
        let s = provider.probe().unwrap();
        let power = cap(&s, "cpu_power_limit");
        assert_eq!(
            (power.min, power.max, power.step),
            (Some(15), Some(65), Some(1))
        );
        assert_eq!(power.default, 45);
        assert_eq!(power.current, 35);
        assert!(!power.verified);
        assert_eq!(cap(&s, "gpu_mux").current, "hybrid");
        assert!(cap(&s, "gpu_mux").reboot);
        assert_eq!(cap(&s, "gpu_egpu_enable").current, 3);
        assert_eq!(cap(&s, "gpu_dgpu_disable").current, false);
        assert!(s.capabilities.iter().all(|c| !c.writable));
        assert_eq!(cap(&s, "gpu_power_limit").status, Status::Unavailable);
        tree.put("sys/class/drm/card0/device/power/runtime_status", "active");
        assert_eq!(
            cap(&provider.probe().unwrap(), "gpu_power_limit").current,
            17
        );
    }

    #[test]
    fn driver_bound_lightbar_respects_triggers_and_write_only_keyboard() {
        let tree = Tree::new();
        let led = "sys/class/leds/asus::lightbar";
        tree.link(&format!("{led}/device"), WMI);
        tree.link("sys/class/leds/asus::kbd_backlight/device", WMI);
        tree.put(
            "sys/class/leds/asus::kbd_backlight/kbd_rgb_mode",
            "not a readable protocol",
        );
        tree.put(&format!("{led}/brightness"), "0");
        tree.put(&format!("{led}/max_brightness"), "1");
        tree.put(&format!("{led}/trigger"), "none [timer]");
        let mut provider = tree.provider(true);
        let s = provider.probe().unwrap();
        assert_eq!(cap(&s, "rgb_lightbar").status, Status::Unverified);
        assert!(!cap(&s, "rgb_lighting").readable);
        tree.put(&format!("{led}/trigger"), "[none] timer");
        let fresh = provider.probe().unwrap();
        provider
            .write(cap(&fresh, "rgb_lightbar"), &json!(true))
            .unwrap();
        assert_eq!(
            cap(&provider.probe().unwrap(), "rgb_lightbar").current,
            true
        );
    }

    #[test]
    fn raw_curve_is_not_mistaken_for_a_second_tachometer() {
        let tree = Tree::new();
        let hwmon = "sys/class/hwmon/hwmon43";
        tree.put(&format!("{hwmon}/name"), "asus");
        tree.put(&format!("{hwmon}/fan2_input"), "2200");
        tree.link(&format!("{hwmon}/device"), WMI);
        let curve = format!("{WMI}/hwmon/hwmon47");
        tree.put(&format!("{curve}/name"), "asus_custom_fan_curve");
        tree.put(&format!("{curve}/pwm2_enable"), "1");
        for i in 1..=8 {
            tree.put(
                &format!("{curve}/pwm2_auto_point{i}_temp"),
                &(25 + i * 5).to_string(),
            );
            tree.put(
                &format!("{curve}/pwm2_auto_point{i}_pwm"),
                &(60 + i * 20).to_string(),
            );
        }
        let mut provider = tree.provider(true);
        let s = provider.probe().unwrap();
        let fans: Vec<_> = s.sensors.iter().filter(|r| r.kind == "fan").collect();
        assert_eq!(fans.len(), 1);
        assert_eq!(fans[0].device, "gpu-fan");
        assert_eq!(fans[0].value, Some(2200.));
        assert_eq!(cap(&s, "fan_curve").current, "custom");
        assert!(!cap(&s, "fan_curve").writable);
        assert_eq!(cap(&s, "fan_curve_points").current[7]["pwm"], 220);
        tree.put(&format!("{curve}/pwm2_auto_point8_pwm"), "999");
        assert_eq!(
            cap(&provider.probe().unwrap(), "fan_curve_points").status,
            Status::Unavailable
        );
    }
}
