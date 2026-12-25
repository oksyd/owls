//! The compositor and all input nodes are fixtures. Never use the login bus.
use super::*;
use crate::core::Change;
use std::{
    fs,
    io::{BufRead, BufReader},
    os::unix::fs::symlink,
    path::Path,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
};
use zbus::connection::Builder;

fn fixture(root: &Path) -> (Linux, Snapshot) {
    let dmi = root.join("sys/class/dmi/id");
    let class = root.join("sys/class/input");
    let dir = root.join("sys/devices/platform/serio1/input/input6");
    let event = dir.join("event7");
    for path in [&dmi, &class, &event, &dir.join("id"), &dir.join("device")] {
        fs::create_dir_all(path).unwrap();
    }
    fs::write(dmi.join("sys_vendor"), "LENOVO").unwrap();
    fs::write(dmi.join("product_family"), "ThinkPad T").unwrap();
    symlink("psmouse", dir.join("device/driver")).unwrap();
    symlink(&dir, class.join("input6")).unwrap();
    symlink(&event, class.join("event7")).unwrap();
    symlink(&dir, event.join("device")).unwrap();
    for (key, value) in [
        ("inhibited", "0"),
        ("properties", "21"),
        ("name", "TPPS/2 IBM TrackPoint"),
        ("id/bustype", "0011"),
        ("id/vendor", "0002"),
        ("id/product", "000a"),
    ] {
        fs::write(dir.join(key), value).unwrap();
    }
    let kernel = Linux::from_root(root);
    let mut state = Snapshot {
        service: "local".into(),
        ..Default::default()
    };
    state.device.vendor = "LENOVO".into();
    crate::providers::lenovo::probe(&kernel, &mut state, false);
    (kernel, state)
}

#[test]
fn matches_the_enabled_internal_input_and_event_node_only() {
    let dir = tempfile::tempdir().unwrap();
    let (kernel, mut state) = fixture(dir.path());
    let stick = kernel.scroll_stick().unwrap();
    assert_eq!(stick.event, "event7");
    assert!(target(&state).is_some());
    state.simulated = true;
    assert!(target(&state).is_none());
    let class = dir.path().join("sys/class/input");
    let input = class.join("input6");
    for (file, invalid) in [
        ("inhibited", "1"),
        ("id/bustype", "0003"),
        ("properties", "1"),
        ("name", "Mouse"),
    ] {
        let path = input.join(file);
        let original = fs::read(&path).unwrap();
        fs::write(&path, invalid).unwrap();
        assert!(kernel.scroll_stick().is_none());
        fs::write(path, original).unwrap();
    }
    symlink(&input, class.join("input8")).unwrap();
    assert!(kernel.scroll_stick().is_none());
    fs::remove_file(class.join("input8")).unwrap();
    fs::remove_file(class.join("event7")).unwrap();
    symlink(&input, class.join("event7")).unwrap();
    assert!(kernel.scroll_stick().is_none());
}

struct Bus(Child);
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Default, Clone)]
struct Device {
    active: Arc<AtomicBool>,
    locked: Arc<AtomicBool>,
    ignore: Arc<AtomicBool>,
    writes: Arc<AtomicUsize>,
}

#[zbus::interface(name = "org.kde.KWin.InputDevice")]
impl Device {
    #[zbus(property, name = "name")]
    fn name(&self) -> &str {
        "TPPS/2 IBM TrackPoint"
    }
    #[zbus(property, name = "sysName")]
    fn sys_name(&self) -> &str {
        "event7"
    }
    #[zbus(property, name = "vendor")]
    fn vendor(&self) -> u32 {
        2
    }
    #[zbus(property, name = "product")]
    fn product(&self) -> u32 {
        10
    }
    #[zbus(property, name = "pointer")]
    fn pointer(&self) -> bool {
        true
    }
    #[zbus(property, name = "enabled")]
    fn enabled(&self) -> bool {
        true
    }
    #[zbus(property, name = "touchpad")]
    fn touchpad(&self) -> bool {
        false
    }
    #[zbus(property, name = "supportedButtons")]
    fn buttons(&self) -> i32 {
        7
    }
    #[zbus(property, name = "supportsScrollOnButtonDown")]
    fn supports(&self) -> bool {
        true
    }
    #[zbus(property, name = "scrollButton")]
    fn button(&self) -> u32 {
        0x112
    }
    #[zbus(property, name = "scrollButtonLock")]
    fn lock(&self) -> bool {
        self.locked.load(SeqCst)
    }
    #[zbus(property, name = "scrollTwoFinger")]
    fn two_finger(&self) -> bool {
        false
    }
    #[zbus(property, name = "scrollEdge")]
    fn edge(&self) -> bool {
        false
    }
    #[zbus(property, name = "scrollOnButtonDown")]
    fn scroll(&self) -> bool {
        self.active.load(SeqCst)
    }
    #[zbus(property, name = "scrollOnButtonDown")]
    fn set_scroll(&self, value: bool) {
        self.writes.fetch_add(1, SeqCst);
        if !self.ignore.load(SeqCst) {
            self.active.store(value, SeqCst);
        }
    }
}

#[tokio::test]
async fn preview_conflicts_and_readback_on_a_private_user_bus() {
    let dir = tempfile::tempdir().unwrap();
    let (kernel, state) = fixture(dir.path());
    let config = dir.path().join("session.conf");
    fs::write(
        &config,
        include_str!("../../../tests/integration/session.conf").replace("org.owls.Daemon1", NAME),
    )
    .unwrap();
    let child = Command::new("dbus-daemon")
        .args(["--nofork", "--print-address=1", "--config-file"])
        .arg(config)
        .arg(format!(
            "--address=unix:path={}",
            dir.path().join("bus").display()
        ))
        .stdout(Stdio::piped())
        .spawn();
    if child
        .as_ref()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        // A headless build may have no D-Bus installation.
        return;
    }
    let mut bus = Bus(child.unwrap());
    let address = BufReader::new(bus.0.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    assert!(address.starts_with("unix:"));
    let device = Device::default();
    let _service = Builder::address(address.as_str())
        .unwrap()
        .name(NAME)
        .unwrap()
        .serve_at(format!("{PATH}/event7"), device.clone())
        .unwrap()
        .build()
        .await
        .unwrap();
    let desktop = KWin {
        kernel: Arc::new(kernel),
        bus: Builder::address(address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap(),
    };
    let mut request = Request::new(Action::Set {
        change: Change {
            kind: KIND.into(),
            device: Some("trackpoint".into()),
            value: json!(true),
        },
    });
    request.dry_run = true;
    let preview = execute(&desktop, &request, state.clone()).await.unwrap();
    assert_eq!(preview.data[0]["status"], "preview");
    assert_eq!(device.writes.load(SeqCst), 0);
    assert_eq!(
        service_call(request.clone(), Duration::from_millis(1))
            .await
            .code,
        3
    );
    request.expected_revision = Some(preview.snapshot.unwrap().revision);
    request.dry_run = false;
    device.active.store(true, SeqCst);
    assert_eq!(
        execute(&desktop, &request, state.clone())
            .await
            .unwrap_err()
            .code,
        6
    );
    device.active.store(false, SeqCst);
    device.locked.store(true, SeqCst);
    assert_eq!(
        execute(&desktop, &request, state.clone())
            .await
            .unwrap_err()
            .code,
        6
    );
    assert_eq!(device.writes.load(SeqCst), 0);
    device.locked.store(false, SeqCst);
    let result = execute(&desktop, &request, state.clone()).await.unwrap();
    assert_eq!(result.data[0]["status"], "verified");
    assert_eq!(result.data[0]["actual"], true);
    assert_eq!(device.writes.load(SeqCst), 1);
    request.expected_revision = None;
    let no_op = execute(&desktop, &request, state.clone()).await.unwrap();
    assert_eq!(no_op.data[0]["status"], "unchanged");
    assert_eq!(device.writes.load(SeqCst), 1);
    device.ignore.store(true, SeqCst);
    if let Action::Set { change } = &mut request.action {
        change.value = json!(false);
    }
    assert_eq!(
        execute(&desktop, &request, state).await.unwrap_err().code,
        12
    );
    assert_eq!(device.writes.load(SeqCst), 2);
    assert!(device.active.load(SeqCst));
}
