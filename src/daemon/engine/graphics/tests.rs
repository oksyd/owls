//! Native-shaped fixture: returns a new firmware value immediately on MUX
//! writes, while the panel is still routed through its previous GPU.
use super::*;
use crate::core::{Action, Provider, Request, policy::Config};
use std::{
    fs,
    sync::{Arc, Mutex},
};

struct Device {
    mode: &'static str,
    ac: Option<bool>,
    busy: bool,
    ignore_write: bool,
    writes: usize,
    thinkpad: bool,
    sci: bool,
}

#[derive(Clone)]
struct Fixture(Arc<Mutex<Device>>);

impl Fixture {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(Device {
            mode: "hybrid",
            ac: Some(true),
            busy: false,
            ignore_write: false,
            writes: 0,
            thinkpad: false,
            sci: false,
        })))
    }
    fn engine(&self, file: Option<&Path>) -> Engine {
        let worker = crate::daemon::worker::Worker::start(Box::new(self.clone())).unwrap();
        Engine::new(
            Box::new(worker),
            file.map(Path::to_owned),
            Ok(Config::default()),
        )
    }
}

impl Provider for Fixture {
    fn verify_gpu_route(&mut self, cap: &Capability) -> Result<()> {
        let device = self.0.lock().unwrap();
        if device.busy || cap.current != device.mode {
            return Err(Failure::new(12, "Missing display route"));
        }
        Ok(())
    }
    fn probe(&mut self) -> Result<Snapshot> {
        let device = self.0.lock().unwrap();
        Ok(Snapshot {
            ac_connected: device.ac,
            capabilities: vec![Capability {
                kind: "gpu_switch".into(),
                device: "system".into(),
                controller: if device.thinkpad {
                    "think-lmi"
                } else if device.sci {
                    "asus-sci"
                } else {
                    "asus-armoury"
                }
                .into(),
                source: if device.thinkpad {
                    "firmware-attributes"
                } else if device.sci {
                    "ATKACPI"
                } else {
                    "asus-armoury"
                }
                .into(),
                id: if device.thinkpad {
                    "think-lmi.gpu.mode"
                } else {
                    "asus.gpu.mode"
                }
                .into(),
                status: Status::Available,
                writable: true,
                readable: true,
                verified: true,
                current: json!(device.mode),
                choices: if device.thinkpad {
                    vec!["hybrid".into(), "discrete".into()]
                } else {
                    vec!["eco".into(), "hybrid".into(), "discrete".into()]
                },
                ..Default::default()
            }],
            ..Default::default()
        })
    }
    fn check_gpu(&mut self, cap: &Capability, _: &Value) -> Result<()> {
        assert!(!cap.choices.iter().any(|v| v == "auto"));
        if self.0.lock().unwrap().busy {
            return Err(Failure::new(6, "GPU in use"));
        }
        Ok(())
    }
    fn write(&mut self, cap: &Capability, value: &Value) -> Result<()> {
        self.check_gpu(cap, value)?;
        let mut device = self.0.lock().unwrap();
        device.writes += 1;
        let mode = match value.as_str() {
            Some("eco") => "eco",
            Some("hybrid") => "hybrid",
            Some("discrete") => "discrete",
            _ => panic!("software policy passed to firmware"),
        };
        let reboot = safety::mux_change(&cap.current, value);
        if !device.ignore_write {
            device.mode = mode;
        }
        if reboot {
            return Err(Failure::new(7, "Restart to verify"));
        }
        Ok(())
    }
}

fn request(mode: &str) -> Request {
    Request::new(Action::Set {
        change: Change {
            kind: "gpu_switch".into(),
            device: None,
            value: json!(mode),
        },
    })
}

fn change(engine: &mut Engine, mode: &str) -> Response {
    let mut req = request(mode);
    req.dry_run = true;
    let preview = engine.handle(req.clone());
    if !preview.success {
        return preview;
    }
    req.expected_revision = Some(preview.snapshot.unwrap().revision);
    req.confirmed = true;
    req.dry_run = false;
    engine.handle(req)
}

fn current(engine: &mut Engine, kind: &str) -> Value {
    engine
        .handle(Request::new(Action::Status))
        .snapshot
        .unwrap()
        .capabilities
        .into_iter()
        .find(|cap| cap.kind == kind)
        .map(|cap| cap.current)
        .unwrap_or_default()
}

#[test]
fn desktop_controls_checks_the_shared_mux_record_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let record = path.with_added_extension("gpu-pending.json");
    let device = Fixture::new();
    device.0.lock().unwrap().sci = true;
    let desktop = || Engine::desktop_controls(Box::new(device.clone()), &path);
    let mut tray = desktop();
    let mut cli = desktop();
    let mut req = request("eco");
    req.dry_run = true;
    let preview = tray.handle(req.clone());
    assert!(safety::valid_gpu_preview(&req, &preview));
    assert_eq!(device.0.lock().unwrap().writes, 0);
    assert!(!record.exists());
    assert_eq!(change(&mut cli, "discrete").code, 7);
    req.dry_run = false;
    req.confirmed = true;
    req.expected_revision = Some(preview.snapshot.unwrap().revision);
    assert_eq!(tray.handle(req).code, 6);
    assert_eq!(current(&mut tray, "gpu_pending"), "discrete");
    assert_eq!(current(&mut desktop(), "gpu_switch"), "hybrid");
    assert_eq!(device.0.lock().unwrap().writes, 1);
    let old = fs::read_to_string(&record)
        .unwrap()
        .replace("test-boot", "past-boot");
    fs::write(&record, old).unwrap();
    assert_eq!(current(&mut desktop(), "gpu_switch"), "discrete");
    assert!(!record.exists());
    tray.handle(Request::new(Action::Probe));
    assert_eq!(current(&mut tray, "gpu_pending"), Value::Null);
    assert_eq!(current(&mut tray, "gpu_switch"), "discrete");
    assert!(!path.exists());
}

#[test]
fn native_confirmation_rechecks_power_and_conflicts() {
    let device = Fixture::new();
    let mut engine = device.engine(None);
    let mut req = request("eco");
    req.confirmed = true;
    assert_eq!(engine.handle(req.clone()).code, 11);
    req.dry_run = true;
    let result = engine.handle(req.clone());
    assert_eq!(result.data[0]["target"], "eco");
    req.expected_revision = Some(result.snapshot.unwrap().revision);
    req.dry_run = false;
    device.0.lock().unwrap().busy = true;
    assert_eq!(engine.handle(req.clone()).code, 6);
    device.0.lock().unwrap().busy = false;
    device.0.lock().unwrap().ac = Some(false);
    assert_eq!(engine.handle(req).code, 6);
    assert_eq!(change(&mut engine, "discrete").code, 6);
    assert_eq!(device.0.lock().unwrap().writes, 0);
    assert_eq!(change(&mut engine, "eco").code, 0);
    assert_eq!(change(&mut engine, "discrete").code, 6);
    assert_eq!(device.0.lock().unwrap().writes, 1);
}

#[test]
fn optimized_debounces_unplug_checks_clients_and_can_exit_without_a_write() {
    let device = Fixture::new();
    let mut engine = device.engine(None);
    assert_eq!(change(&mut engine, "auto").code, 0);
    assert_eq!(current(&mut engine, "gpu_policy"), "auto");
    assert_eq!(current(&mut engine, "gpu_switch"), "hybrid");
    let now = Instant::now();
    device.0.lock().unwrap().ac = Some(false);
    engine.refresh(true).unwrap();
    engine.graphics_tick(now);
    engine.graphics_tick(now + Duration::from_secs(2));
    device.0.lock().unwrap().busy = true;
    engine.graphics_tick(now + Duration::from_secs(4));
    device.0.lock().unwrap().busy = false;
    engine.graphics_tick(now + Duration::from_secs(10));
    assert_eq!(device.0.lock().unwrap().writes, 0);
    engine.graphics_tick(now + Duration::from_secs(35));
    assert_eq!(current(&mut engine, "gpu_switch"), "eco");
    device.0.lock().unwrap().ac = Some(true);
    engine.refresh(true).unwrap();
    engine.graphics_tick(now + Duration::from_secs(36));
    engine.graphics_tick(now + Duration::from_secs(40));
    assert_eq!(current(&mut engine, "gpu_switch"), "hybrid");
    assert_eq!(change(&mut engine, "hybrid").code, 0);
    assert_eq!(current(&mut engine, "gpu_policy"), "manual");
    assert_eq!(device.0.lock().unwrap().writes, 2);
}

#[test]
fn optimized_resumes_after_a_read_timeout_only_after_a_fresh_debounce() {
    let device = Fixture::new();
    let mut engine = device.engine(None);
    assert_eq!(change(&mut engine, "auto").code, 0);
    let now = Instant::now();
    device.0.lock().unwrap().ac = Some(false);
    engine.refresh(true).unwrap();
    engine.graphics_tick(now);
    engine.state.deferred.push("gpu_switch");
    engine.state.capabilities[0] =
        engine.state.capabilities[0].unavailable("Local hardware query timed out");
    engine.graphics_tick(now + Duration::from_secs(5));
    assert!(engine.graphics.enabled());
    engine.refresh(true).unwrap();
    engine.graphics_tick(now + Duration::from_secs(10));
    assert_eq!(device.0.lock().unwrap().writes, 0);
    engine.graphics_tick(now + Duration::from_secs(14));
    assert_eq!(device.0.lock().unwrap().writes, 1);
}

#[test]
fn optimized_stops_on_unconfirmed_loss_rebinding_or_permissions_change() {
    for cause in ["unmarked", "board", "source", "permissions", "mode"] {
        let device = Fixture::new();
        let mut engine = device.engine(None);
        assert_eq!(change(&mut engine, "auto").code, 0);
        let now = Instant::now();
        if cause != "unmarked" {
            engine.state.deferred.push("gpu_switch");
        }
        engine.state.capabilities[0] =
            engine.state.capabilities[0].unavailable("Local hardware query timed out");
        engine.graphics_tick(now);
        if cause != "unmarked" {
            assert!(engine.graphics.enabled());
            engine.refresh(true).unwrap();
            match cause {
                "board" => engine.state.motherboard.bios = "changed".into(),
                "source" => engine.state.capabilities[0].source = "other".into(),
                "permissions" => engine.state.capabilities[0].writable = false,
                "mode" => engine.state.capabilities[0].current = json!("eco"),
                _ => unreachable!(),
            }
            engine.graphics_tick(now + Duration::from_secs(4));
        }
        assert!(!engine.graphics.enabled(), "{cause}");
        assert_eq!(device.0.lock().unwrap().writes, 0);
    }
}

#[test]
fn optimized_never_retries_a_failed_write_or_overrides_an_external_change() {
    let device = Fixture::new();
    let mut engine = device.engine(None);
    assert_eq!(change(&mut engine, "auto").code, 0);
    device.0.lock().unwrap().mode = "eco";
    engine.refresh(true).unwrap();
    engine.graphics_tick(Instant::now());
    assert!(!engine.graphics.enabled());
    device.0.lock().unwrap().ac = None;
    engine.refresh(true).unwrap();
    assert_eq!(change(&mut engine, "auto").code, 6);
    device.0.lock().unwrap().ac = Some(true);
    device.0.lock().unwrap().ignore_write = true;
    engine.refresh(true).unwrap();
    assert_eq!(change(&mut engine, "auto").code, 12);
    engine.tick();
    assert!(!engine.graphics.enabled());
    assert_eq!(device.0.lock().unwrap().writes, 1);
}

#[test]
fn failed_manual_switch_reports_that_optimized_stopped() {
    let device = Fixture::new();
    let mut engine = device.engine(None);
    assert_eq!(change(&mut engine, "auto").code, 0);
    device.0.lock().unwrap().ignore_write = true;
    let reply = change(&mut engine, "eco");
    assert_eq!(reply.code, 12);
    assert_eq!(reply.data[0]["status"], "unverified");
    assert_eq!(reply.data[0]["policy"], "auto");
    assert_eq!(reply.data[0]["target"], "eco");
    assert_eq!(reply.data[0]["actual"], "hybrid");
    let snapshot = reply.snapshot.unwrap();
    assert!(snapshot.capabilities.iter().any(|cap| {
        cap.kind == "gpu_policy" && cap.readable && cap.verified && cap.current == "manual"
    }));
}

#[test]
fn mux_survives_service_restart_until_boot_change_and_readback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let file = path.with_added_extension("gpu-pending.json");
    let device = Fixture::new();
    let mut engine = device.engine(Some(&path));
    let mut preview = request("discrete");
    preview.dry_run = true;
    assert_eq!(engine.handle(preview).data[0]["reboot"], true);
    assert!(!file.exists());
    let reply = change(&mut engine, "discrete");
    assert_eq!(reply.code, 7);
    assert_eq!(reply.outcome(), crate::core::Outcome::PendingReboot);
    assert_eq!(reply.data[0]["status"], "pending_reboot");
    assert!(reply.data[0].get("error").is_none());
    assert_eq!(reply.data[0]["actual"], "hybrid");
    assert!(
        reply
            .snapshot
            .unwrap()
            .capabilities
            .iter()
            .any(|c| c.kind == "gpu_pending" && c.reboot)
    );
    drop(engine);
    let mut engine = device.engine(Some(&path));
    assert_eq!(current(&mut engine, "gpu_switch"), "hybrid");
    assert_eq!(current(&mut engine, "gpu_pending"), "discrete");
    assert_eq!(change(&mut engine, "eco").code, 6);
    drop(engine);
    let data = fs::read_to_string(&file)
        .unwrap()
        .replace("test-boot", "past-boot");
    fs::write(&file, data).unwrap();
    device.0.lock().unwrap().busy = true;
    let mut engine = device.engine(Some(&path));
    assert_eq!(current(&mut engine, "gpu_switch"), Value::Null);
    assert!(
        engine
            .state
            .capabilities
            .iter()
            .any(|c| c.kind == "gpu_pending" && !c.reboot)
    );
    assert!(file.exists());
    device.0.lock().unwrap().busy = false;
    engine.handle(Request::new(Action::Probe));
    assert_eq!(current(&mut engine, "gpu_switch"), "discrete");
    assert_eq!(current(&mut engine, "gpu_pending"), Value::Null);
    assert!(!file.exists());
    assert_eq!(change(&mut engine, "auto").code, 6);
    assert_eq!(change(&mut engine, "eco").code, 6);
    assert_eq!(change(&mut engine, "hybrid").code, 7);
    assert_eq!(device.0.lock().unwrap().writes, 2);
}

#[test]
fn mux_rejected_after_boot_reports_original_route_without_retrying() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let file = path.with_added_extension("gpu-pending.json");
    let device = Fixture::new();
    device.0.lock().unwrap().ignore_write = true;
    let mut engine = device.engine(Some(&path));
    assert_eq!(change(&mut engine, "discrete").code, 7);
    drop(engine);
    let data = fs::read_to_string(&file)
        .unwrap()
        .replace("test-boot", "past-boot");
    fs::write(&file, data).unwrap();
    let mut engine = device.engine(Some(&path));
    assert_eq!(current(&mut engine, "gpu_switch"), "hybrid");
    assert!(!file.exists());
    assert!(
        engine
            .alerts
            .iter()
            .any(|entry| entry.contains("did not change"))
    );
    assert_eq!(device.0.lock().unwrap().writes, 1);
}

#[test]
fn invalid_journal_blocks_gpu_writes_without_overwriting_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let file = path.with_added_extension("gpu-pending.json");
    fs::write(&file, b"broken").unwrap();
    let device = Fixture::new();
    let mut engine = device.engine(Some(&path));
    assert_eq!(change(&mut engine, "eco").code, 6);
    assert_eq!(device.0.lock().unwrap().writes, 0);
    assert_eq!(fs::read(file).unwrap(), b"broken");
}

#[test]
fn thinkpad_mux_requires_firmware_confirmation_and_waits_for_verified_boot() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    let device = Fixture::new();
    device.0.lock().unwrap().thinkpad = true;
    let mut engine = device.engine(Some(&file));
    for unsupported in ["auto", "eco"] {
        assert_eq!(change(&mut engine, unsupported).code, 3);
    }
    assert_eq!(change(&mut engine, "discrete").code, 11);
    let mut req = request("discrete");
    req.dry_run = true;
    let response = engine.handle(req.clone());
    assert!(safety::valid_gpu_preview(&req, &response));
    assert_eq!(response.data[0]["gpu_firmware"], true);
    assert!(safety::firmware_graphics_request(&mut req, &response));
    req.dry_run = false;
    req.confirmed = true;
    assert_eq!(engine.handle(req.clone()).code, 11);
    assert_eq!(device.0.lock().unwrap().writes, 0);
    req.expected_revision = Some(response.snapshot.unwrap().revision);
    let result = engine.handle(req);
    assert_eq!(result.code, 7);
    drop(engine);
    let mut engine = device.engine(Some(&file));
    assert_eq!(current(&mut engine, "gpu_switch"), "hybrid");
    assert_eq!(current(&mut engine, "gpu_pending"), "discrete");
    drop(engine);
    let record = file.with_added_extension("gpu-pending.json");
    let text = fs::read_to_string(&record)
        .unwrap()
        .replace("test-boot", "past-boot");
    fs::write(&record, text).unwrap();
    let mut engine = device.engine(Some(&file));
    assert_eq!(current(&mut engine, "gpu_switch"), "discrete");
    assert!(!record.exists());
    assert_eq!(device.0.lock().unwrap().writes, 1);
}
