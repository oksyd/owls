//! Named STRIX headers only. Hardware always runs its original Smart Fan IV
//! temperature loop. A boost can raise the duty floor but cannot turn it off.
use crate::{
    core::{Capability, Failure, Snapshot, Status, policy::Cooling},
    hal::journal,
    hal::linux::{
        Linux,
        strix_cooling::{self as hw, Header},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, io, path::PathBuf};

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Saved {
    binding: hw::Binding,
    boot: String,
    name: String,
    original: [u8; 4],
    target: [u8; 4],
}

impl Saved {
    fn matches(&self, curve: &hw::Curve, pump: bool) -> bool {
        self.binding == curve.binding
            && journal::boot::matches(&self.boot) == Some(true)
            && self.target == curve.duty
            && self.valid(pump)
    }

    fn reset_after_boot(&self, curve: &hw::Curve, pump: bool) -> bool {
        journal::boot::matches(&self.boot) == Some(false)
            && self.binding.same_layout(&curve.binding)
            && self.original == curve.duty
            && self.valid(pump)
    }

    fn valid(&self, pump: bool) -> bool {
        hw::valid_duty(&self.original)
            && hw::valid_duty(&self.target)
            && self.original != self.target
            && self.original.iter().zip(self.target).all(|(a, b)| *a <= b)
            && !self.name.is_empty()
            && self.name.len() <= 64
            && self.name != "auto"
            && self
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            && (!pump || self.name == "boost" && self.target == [255; 4])
    }
}

pub(crate) struct Control {
    pub capability: Capability,
    path: PathBuf,
    curve: hw::Curve,
    minimum: u32,
    saved: Option<Saved>,
    reset: Option<Saved>,
    offers: Vec<(String, [u8; 4])>,
}

fn unavailable() -> Failure {
    Failure::new(
        6,
        "Check the STRIX header, speed, temperature source and original fan curve",
    )
}

impl Control {
    pub(crate) fn write(&self, kernel: &Linux, value: &Value) -> Result<(), Failure> {
        let (_, desired) = self
            .offers
            .iter()
            .find(|(name, _)| value == name)
            .ok_or_else(|| Failure::new(2, "Unsupported hardware curve"))?;
        let restore = self.saved.is_some();
        if restore && value != "auto" {
            return Err(unavailable());
        }
        let mut started = false;
        let begin = || -> io::Result<()> {
            let recorded = journal::load::<Saved>(&self.path)?;
            if recorded.as_ref() != self.saved.as_ref().or(self.reset.as_ref()) {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            if !restore {
                let record = Saved {
                    binding: self.curve.binding.clone(),
                    boot: journal::boot::mark().ok_or(io::ErrorKind::InvalidData)?,
                    name: value.as_str().ok_or(io::ErrorKind::InvalidInput)?.into(),
                    original: self.curve.duty,
                    target: *desired,
                };
                // Only replace an old-boot record on an explicit new command,
                // once firmware has restored every original point.
                if self.reset.is_some() {
                    fs::remove_file(&self.path)?;
                }
                journal::create(&self.path, &record)?;
            }
            started = true;
            Ok(())
        };
        // After any write attempt keep the record on failure. A partial
        // curve cannot be lower than the recorded baseline.
        if let Err(err) = self
            .curve
            .set(kernel, *desired, self.minimum, restore, begin)
        {
            if started {
                return Err(Failure::new(
                    12,
                    "STRIX curve change stopped. Verify the header and saved curve before further changes",
                ));
            }
            return Err(if err.kind() == io::ErrorKind::WouldBlock || restore {
                unavailable()
            } else {
                Failure::new(6, "Cannot save the original STRIX curve")
            });
        }
        if restore {
            fs::remove_file(&self.path).map_err(|_| {
                Failure::new(
                    12,
                    "Original curve applied. Could not remove the recovery record",
                )
            })?;
        }
        Ok(())
    }
}

const DRIVER: &str = "nct6775";
const CHIP: &str = "NCT6798";
pub(crate) fn probe(
    kernel: &Linux,
    s: &mut Snapshot,
    enabled: bool,
    settings: &Cooling,
) -> Vec<Control> {
    if !crate::core::strix(s) {
        return vec![];
    }
    let pump = settings.pump.as_ref().filter(|p| {
        p.board == s.motherboard.model && p.bios == s.motherboard.bios && p.allow_full_speed
    });
    let pump_min = pump.map_or(1, |p| p.minimum_rpm);
    let mut controls = Vec::new();
    for port in hw::probe(kernel, pump_min) {
        let Some(tach) = s
            .sensors
            .iter_mut()
            .find(|v| v.device == "motherboard" && v.kind == "fan" && v.id == port.tach)
        else {
            continue;
        };
        let header = port.header;
        let device = header.name();
        let is_pump = header == Header::Pump;
        let prefix = if is_pump { "pump" } else { "fan" };
        if is_pump {
            tach.kind = "pump".into();
        }
        tach.name = header.label();
        tach.device = device.clone();
        // Keep the kernel channel in the ID so existing alarm bindings survive.
        let tach_ok = tach.status == "valid" && tach.value.is_some_and(|v| v > 0. && v < 65535.);
        let base = |kind: &str, current: Value| Capability {
            id: format!("asus.strix.{device}.{kind}"),
            device: device.clone(),
            kind: kind.into(),
            controller: CHIP.into(),
            source: DRIVER.into(),
            readable: !current.is_null(),
            current,
            verified: true,
            status: Status::ReadOnly,
            updated_at: s.timestamp,
            ..Default::default()
        };
        if let Some(pwm) = port.pwm {
            let mut cap = base(&format!("{prefix}_pwm"), json!(pwm));
            cap.unit = "PWM".into();
            cap.condition = port.tach.clone();
            s.capabilities.push(cap);
        }
        let kind = if is_pump { "pump_mode" } else { "fan_curve" };
        let Some(curve) = port.curve.filter(|_| tach_ok) else {
            let mut cap = base(
                kind,
                json!(match port.mode {
                    Some(0) => "full_speed",
                    Some(1) => "manual",
                    Some(2) => "thermal_cruise",
                    Some(3) => "speed_cruise",
                    Some(5) => "smart_fan",
                    _ => "unknown",
                }),
            );
            cap.condition = "Requires an active Smart Fan IV PWM curve and healthy feedback".into();
            cap.verified = false;
            s.capabilities.push(cap);
            continue;
        };
        let path = settings
            .path
            .as_ref()
            .map(|p| p.with_added_extension(format!("strix.{device}.json")));
        let (saved, reset, conflict) = match path.as_ref().map(|p| journal::load::<Saved>(p)) {
            None | Some(Ok(None)) => (None, None, false),
            Some(Ok(Some(saved))) if saved.matches(&curve, is_pump) => (Some(saved), None, false),
            Some(Ok(Some(record))) if record.reset_after_boot(&curve, is_pump) => {
                (None, Some(record), false)
            }
            _ => (None, None, true),
        };
        let current = if conflict {
            "unknown"
        } else {
            saved.as_ref().map_or("auto", |s| s.name.as_str())
        };
        let mut cap = base(kind, json!(current));
        let temps = curve.binding.temperatures;
        let mut offers = if let Some(saved) = &saved {
            vec![("auto".into(), saved.original)]
        } else {
            super::offers(temps, curve.duty, is_pump, &settings.curves)
        };
        let mut points = base(
            &format!("{prefix}_curve_points"),
            super::points(temps, curve.duty, &offers),
        );
        if let Some(active) = &saved {
            points.default = json!(active.original);
        }
        // Invalidate a previous preview if the bound controller or temperature
        // source changed, even when all of the values happen to be identical.
        points
            .id
            .push_str(&format!(".{:016x}", curve.binding.generation()));
        s.capabilities.push(points);
        let condition = if conflict {
            cap.status = Status::Conflict;
            cap.verified = false;
            s.alerts.push(format!(
                "{device} curve or controller changed. Review the STRIX recovery record"
            ));
            "Saved curve differs from the active controller. Verify in UEFI"
        } else if is_pump && pump.is_none() {
            "Confirm AIO pump compatibility and minimum RPM in the service configuration"
        } else if !enabled || path.is_none() || !curve.permitted {
            "STRIX header monitoring only"
        } else if offers.is_empty() {
            "No supported curve raises this header's duty"
        } else {
            cap.writable = true;
            cap.status = Status::Available;
            super::condition(saved.is_some(), is_pump)
        };
        if !cap.writable {
            offers.clear();
        }
        cap.choices = offers.iter().map(|(name, _)| name.clone()).collect();
        cap.persistence = "runtime".into();
        cap.condition = condition.into();
        s.capabilities.push(cap.clone());
        if cap.writable
            && let Some(path) = path
        {
            controls.push(Control {
                capability: cap,
                path,
                curve,
                minimum: if is_pump { pump_min } else { 1 },
                saved,
                reset,
                offers,
            });
        }
    }
    controls
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core::{Action, Change, Provider, Request, policy::Config},
        hal::linux::Linux,
        providers::generic::Generic,
    };
    use std::{os::unix::fs::symlink, path::Path};
    struct Board(tempfile::TempDir);
    impl Board {
        fn new() -> Self {
            let obj = Self(tempfile::tempdir().unwrap());
            let root = obj.root();
            let node = root.join("sys/devices/platform/nct6775.656");
            let dir = obj.chip();
            let class = root.join("sys/class/hwmon");
            let driver = root.join("sys/bus/platform/drivers/nct6775");
            for p in [&dir, &driver, &class] {
                fs::create_dir_all(p).unwrap();
            }
            symlink(&node, dir.join("device")).unwrap();
            symlink(driver, node.join("driver")).unwrap();
            symlink(&dir, class.join("hwmon4")).unwrap();
            for (file, v) in [
                ("chassis_type", "3"),
                ("product_name", "System Product Name"),
                ("sys_vendor", "System Integrator"),
                ("board_vendor", "ASUSTeK COMPUTER INC."),
                ("board_name", "ROG STRIX B550-I GAMING"),
                ("board_version", "1.0"),
                ("bios_version", "1010"),
            ] {
                obj.dmi(file, v);
            }
            for (key, value) in [
                ("name", "nct6798"),
                ("temp1_input", "44000"),
                ("temp1_label", "CPUTIN"),
            ] {
                obj.put(key, value);
            }
            for i in 1..=7 {
                obj.put(&format!("fan{i}_input"), "1800");
                obj.put(&format!("pwm{i}"), "120");
                for (setting, v) in [
                    ("enable", "5"),
                    ("mode", "1"),
                    ("temp_sel", "1"),
                    ("weight_temp_sel", "0"),
                ] {
                    obj.put(&format!("pwm{i}_{setting}"), v);
                }
                for (j, (t, v)) in [(30, 70), (50, 100), (65, 145), (80, 205), (90, 255)]
                    .into_iter()
                    .enumerate()
                {
                    let key = format!("pwm{i}_auto_point{}", j + 1);
                    obj.put(&format!("{key}_temp"), &format!("{t}000"));
                    obj.put(&format!("{key}_pwm"), &v.to_string());
                }
            }
            obj
        }
        fn dmi(&self, name: &str, data: &str) {
            let dir = self.root().join("sys/class/dmi/id");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(name), data).unwrap();
        }
        fn root(&self) -> &Path {
            self.0.path()
        }
        fn chip(&self) -> PathBuf {
            self.root()
                .join("sys/devices/platform/nct6775.656/hwmon/hwmon4")
        }
        fn path(&self) -> PathBuf {
            self.root().join("config.toml")
        }
        fn put(&self, key: &str, value: &str) {
            fs::write(self.chip().join(key), format!("{value}\n")).unwrap();
        }
        fn get(&self, key: &str) -> u32 {
            fs::read_to_string(self.chip().join(key))
                .unwrap()
                .trim()
                .parse()
                .unwrap()
        }
        fn config(&self) -> Config {
            Config::parse(
                r#"version=1
[strix_pump]
board="ROG STRIX B550-I GAMING"
bios="1010"
minimum_rpm=800
allow_full_speed=true
[[curves]]
name="render"
hysteresis=0.0
points=[[30.0,25.0],[55.0,80.0],[75.0,100.0]]"#,
            )
            .unwrap()
        }
        fn provider(&self, config: &Config) -> Generic {
            let mut provider = Generic::from_kernel(Linux::from_root(self.root()), true);
            provider.set_cooling(config.cooling(Some(&self.path())));
            provider
        }
        fn channel(&self, device: &str) -> Capability {
            self.provider(&self.config())
                .probe()
                .unwrap()
                .capabilities
                .into_iter()
                .find(|c| {
                    c.device == device && matches!(c.kind.as_str(), "pump_mode" | "fan_curve")
                })
                .unwrap()
        }
    }

    #[test]
    fn fan_changes_need_a_bound_preview_and_restore_only_their_own_curve() {
        use crate::daemon::Engine;
        let board = Board::new();
        let make = || {
            Engine::new(
                Box::new(board.provider(&board.config())),
                Some(board.path()),
                Ok(board.config()),
            )
        };
        let mut engine = make();
        let mut req = Request::new(Action::Set {
            change: Change {
                device: Some("cpu-fan".into()),
                kind: "fan_curve".into(),
                value: json!("render"),
            },
        });
        let prompt = engine.handle(req.clone());
        assert_eq!(prompt.code, 11, "{prompt:?}");
        assert_eq!(prompt.data[0]["pwm_points"][0]["desired"], 70);
        assert_eq!(prompt.data[0]["pwm_points"][3]["desired"], 255);
        assert_eq!(board.get("pwm2_auto_point4_pwm"), 205);
        req.confirmed = true;
        req.expected_revision = Some(prompt.snapshot.unwrap().revision);
        board.put("pwm2_auto_point1_pwm", "72");
        assert_eq!(engine.handle(req.clone()).code, 6);
        req.dry_run = true;
        req.expected_revision = None;
        let preview = engine.handle(req.clone());
        assert_eq!(preview.code, 0);
        req.dry_run = false;
        req.expected_revision = Some(preview.snapshot.unwrap().revision);
        let result = engine.handle(req);
        assert_eq!(result.code, 0, "{result:?}");
        assert_eq!(board.get("pwm2_auto_point4_pwm"), 255);
        assert_eq!(board.get("pwm2_auto_point1_pwm"), 72);
        assert_eq!(board.get("pwm2_auto_point5_pwm"), 255);
        assert_eq!(board.get("pwm1_auto_point4_pwm"), 205);
        assert_eq!(board.get("pwm5_auto_point4_pwm"), 205);
        assert_eq!(board.get("pwm2_enable"), 5);
        drop(engine);
        let active = board.channel("cpu-fan");
        assert_eq!(active.current, "render");
        assert_eq!(active.choices, ["auto"]);
        let mut new = board.provider(&board.config());
        new.probe().unwrap();
        let verify = new
            .probe()
            .unwrap()
            .capabilities
            .into_iter()
            .find(|c| c.id == active.id)
            .unwrap();
        new.write(&verify, &json!("auto")).unwrap();
        assert_eq!(board.get("pwm2_auto_point4_pwm"), 205);
        assert_eq!(board.get("pwm2_auto_point1_pwm"), 72);
        assert_eq!(board.channel("cpu-fan").current, "auto");
    }

    #[test]
    fn header_numbers_are_board_specific_even_when_all_seven_inputs_exist() {
        let tree = Board::new();
        for (model, pump, chassis) in [
            ("ROG STRIX B550-I GAMING", 5, &[1][..]),
            ("ROG STRIX X570-I GAMING", 5, &[1][..]),
            ("ROG STRIX B760-I GAMING WIFI", 6, &[1][..]),
            ("ROG STRIX Z790-E GAMING WIFI II", 7, &[1, 3, 4, 5, 6][..]),
        ] {
            tree.dmi("board_name", model);
            let state = tree.provider(&tree.config()).probe().unwrap();
            let device = |index| {
                state
                    .sensors
                    .iter()
                    .find(|s| s.id == format!("nct6798@nct6775.656.fan{index}"))
                    .unwrap()
                    .device
                    .as_str()
            };
            assert_eq!(device(2), "cpu-fan");
            assert_eq!(device(pump), "aio-pump");
            for (n, &index) in chassis.iter().enumerate() {
                assert_eq!(device(index), format!("chassis-fan-{}", n + 1));
            }
            assert_eq!(
                state
                    .capabilities
                    .iter()
                    .filter(|c| crate::core::safety::strix_header(c))
                    .count(),
                chassis.len() + 2
            );
        }
    }

    #[test]
    fn live_reload_revokes_pump_consent_and_replaces_curves_before_commit() {
        use crate::daemon::Engine;
        let board = Board::new();
        let path = board.path();
        let provider = Generic::from_kernel(Linux::from_root(board.root()), true);
        let mut engine = Engine::from_file(Box::new(provider), Some(path.clone()));
        let mut request = Request::new(Action::Set {
            change: Change {
                device: Some("aio-pump".into()),
                kind: "pump_mode".into(),
                value: json!("boost"),
            },
        });
        request.dry_run = true;
        assert!(!engine.handle(request.clone()).success);
        fs::write(&path, toml::to_string(&board.config()).unwrap()).unwrap();
        let preview = engine.handle(request.clone());
        assert!(preview.success, "{}", preview.message);
        let state = preview.snapshot.unwrap();
        assert!(
            state
                .capabilities
                .iter()
                .any(|c| c.kind == "fan_curve" && c.choices.iter().any(|name| name == "render"))
        );
        request.expected_revision = Some(state.revision);
        request.confirmed = true;
        request.dry_run = false;
        fs::write(&path, "version=1").unwrap();
        let stale = engine.handle(request);
        assert_eq!(stale.code, 6);
        let state = stale.snapshot.unwrap();
        assert!(
            state
                .capabilities
                .iter()
                .any(|c| c.kind == "pump_mode" && !c.writable)
        );
        assert!(
            !state
                .capabilities
                .iter()
                .any(|c| c.choices.iter().any(|name| name == "render"))
        );
        assert_eq!(board.get("pwm5_auto_point1_pwm"), 70);
    }

    #[test]
    fn pump_requires_installation_confirmation_and_never_uses_a_fan_curve() {
        let tree = Board::new();
        let mut defaults = tree.provider(&Config::default());
        let state = defaults.probe().unwrap();
        assert!(
            state
                .sensors
                .iter()
                .any(|r| r.device == "aio-pump" && r.kind == "pump" && r.value == Some(1800.))
        );
        assert!(
            state
                .capabilities
                .iter()
                .any(|c| c.kind == "pump_mode" && !c.writable)
        );
        let mut provider = tree.provider(&tree.config());
        let cap = provider
            .probe()
            .unwrap()
            .capabilities
            .into_iter()
            .find(|c| c.kind == "pump_mode")
            .unwrap();
        assert_eq!(cap.choices, ["boost"]);
        assert!(provider.write(&cap, &json!("airflow")).is_err());
        provider.write(&cap, &json!("boost")).unwrap();
        assert_eq!(tree.get("pwm5_auto_point1_pwm"), 255);
        let cap = provider
            .probe()
            .unwrap()
            .capabilities
            .into_iter()
            .find(|c| c.kind == "pump_mode")
            .unwrap();
        assert_eq!(cap.choices, ["auto"]);
        provider.write(&cap, &json!("auto")).unwrap();
        assert_eq!(tree.get("pwm5_auto_point1_pwm"), 70);
        tree.put("fan5_input", "799");
        assert!(!tree.channel("aio-pump").writable);
        tree.put("fan5_input", "1800");
        tree.dmi("bios_version", "1011");
        assert!(!tree.channel("aio-pump").writable);
    }

    #[test]
    fn a_new_boot_cannot_restore_old_settings_or_reuse_a_partial_curve() {
        let tree = Board::new();
        let mut provider = tree.provider(&tree.config());
        let cap = provider
            .probe()
            .unwrap()
            .capabilities
            .into_iter()
            .find(|c| c.device == "cpu-fan" && c.kind == "fan_curve")
            .unwrap();
        provider.write(&cap, &json!("airflow")).unwrap();
        let path = tree.path().with_added_extension("strix.cpu-fan.json");
        let mut record = journal::load::<Saved>(&path).unwrap().unwrap();
        record.boot = "old-boot".into();
        fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
        assert_eq!(tree.channel("cpu-fan").status, Status::Conflict);
        for (n, v) in record.original.into_iter().enumerate() {
            if n == 3 {
                assert!(!tree.channel("cpu-fan").writable);
            }
            tree.put(&format!("pwm2_auto_point{}_pwm", n + 1), &v.to_string());
        }
        tree.dmi("bios_version", "1011");
        assert!(!tree.channel("cpu-fan").writable);
        tree.dmi("bios_version", "1010");
        let cap = provider
            .probe()
            .unwrap()
            .capabilities
            .into_iter()
            .find(|c| c.device == "cpu-fan" && c.kind == "fan_curve")
            .unwrap();
        assert_eq!(cap.current, "auto");
        assert!(cap.writable && path.exists());
        provider.write(&cap, &json!("render")).unwrap();
        assert_eq!(tree.channel("cpu-fan").current, "render");
    }

    #[test]
    fn never_write_an_unmapped_or_unsafe_channel() {
        let tree = Board::new();
        for (k, v) in [
            ("pwm1_mode", "0"),
            ("pwm1_enable", "1"),
            ("pwm1_temp_sel", "0"),
            ("pwm1_weight_temp_sel", "2"),
            ("fan1_input", "0"),
            ("pwm1_auto_point5_pwm", "240"),
            ("pwm1_auto_point2_pwm", "30"),
            ("temp1_input", "95000"),
        ] {
            let saved = tree.get(k);
            tree.put(k, v);
            assert!(!tree.channel("chassis-fan-1").writable, "{k}");
            tree.put(k, &saved.to_string());
        }
        let mut provider = tree.provider(&tree.config());
        let cap = provider
            .probe()
            .unwrap()
            .capabilities
            .into_iter()
            .find(|c| c.device == "cpu-fan" && c.kind == "fan_curve")
            .unwrap();
        tree.put("pwm2_enable", "1");
        assert!(provider.write(&cap, &json!("airflow")).is_err());
        assert_eq!(tree.get("pwm2_auto_point4_pwm"), 205);
        tree.put("pwm2_enable", "5");
        assert!(tree.channel("cpu-fan").writable);
        assert!(
            !tree
                .path()
                .with_added_extension("strix.cpu-fan.json")
                .exists()
        );
        tree.dmi("board_name", "ROG STRIX B550-F GAMING");
        let state = provider.probe().unwrap();
        assert!(!state.capabilities.iter().any(|cap| cap.source == "nct6775"));
        for bad in [
            "ROG Strix SCAR 18",
            "TUF GAMING B550-I",
            "ROG STRIX B550-I",
            "ROG STRIX B550-I GAMINGX",
        ] {
            tree.dmi("board_name", bad);
            assert!(!crate::core::strix(&provider.probe().unwrap()));
        }
    }
}
