//! A private D-Bus and a simulated compositor. Never query the login session.
use super::*;
use crate::core::Change;
use std::{
    fs,
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering::SeqCst},
    },
};
use zbus::{connection::Builder, zvariant::Str};

fn mode(name: &str, hz: f64, current: bool) -> Mode {
    (
        name.into(),
        1920,
        1080,
        hz,
        1.,
        vec![1., 1.5],
        Props::from([("is-current".into(), current.into())]),
    )
}

fn fixture(high: bool) -> State {
    let id: MonitorId = (
        "eDP-1".into(),
        "BOE".into(),
        "Panel".into(),
        "private-edid".into(),
    );
    let mut scaled = mode("1080-90", 90., false);
    scaled.5 = vec![1.];
    let mut smaller = mode("720-75", 75., false);
    smaller.1 = 1280;
    let mut variable = mode("1080-vrr", 144., false);
    variable
        .6
        .insert("refresh-rate-mode".into(), Str::from("variable").into());
    let modes = vec![
        mode("1080-60", 59.94, !high),
        mode("1080-120", 119.88, high),
        scaled,
        smaller,
        variable,
    ];
    let monitor = (
        id.clone(),
        modes,
        Props::from([("is-builtin".into(), true.into())]),
    );
    let logical = (0, 0, 1.5, 0, true, vec![id], Props::new());
    (
        12 + u32::from(high),
        vec![monitor],
        vec![logical],
        Props::from([
            ("layout-mode".into(), 1u32.into()),
            ("supports-changing-layout-mode".into(), true.into()),
        ]),
    )
}

fn read(state: State) -> Panel {
    parse(state, ":1.2".into(), true).unwrap()
}

#[test]
fn only_unique_full_resolution_modes_at_the_current_scale_are_offered() {
    let panel = read(fixture(false));
    assert!(panel.writable);
    assert_eq!(panel.rates, [60, 120]);
    assert_eq!(panel.millihz, 59_940);
    let mut snapshot = Snapshot::default();
    panel.attach(&mut snapshot);
    let cap = &snapshot.capabilities[0];
    assert!(cap.writable && safety::desktop_refresh(cap));
    assert_eq!(cap.current, 60);
    assert_eq!(cap.choices, ["60", "120"]);
    assert!(
        !serde_json::to_string(&snapshot)
            .unwrap()
            .contains("private-edid")
    );

    let mut ambiguous = fixture(false);
    ambiguous.1[0].1.push(mode("1080-alt", 120., false));
    assert_eq!(read(ambiguous).rates, [60]);
    let mut invalid = fixture(false);
    invalid.1[0].1[0].5.clear();
    invalid.1[0].1.push(mode("1080-other", 60., false));
    assert!(!read(invalid).writable);
}

#[test]
fn rejecting_unrelated_configuration_changes_preserves_read_only_rates() {
    let mut state = fixture(false);
    assert!(!parse(state.clone(), ":1.2".into(), false).unwrap().writable);
    state.1[0].2.insert("color-mode".into(), 1u32.into());
    assert!(!read(state).writable);
    let mut rotated = fixture(false);
    rotated.2[0].3 = 1;
    assert!(!read(rotated).writable);
    let mut extended = fixture(false);
    let mut other = extended.1[0].clone();
    other.0.0 = "HDMI-1".into();
    other.2.clear();
    extended.1.push(other);
    assert!(!read(extended).writable);
    let mut owner_changed = fixture(false);
    owner_changed.1[0].0.3.push('X');
    owner_changed.2[0].5[0].3.push('X');
    let panel = read(fixture(false));
    assert_ne!(panel.revision(120), read(owner_changed).revision(120));
    assert_ne!(panel.revision(60), panel.revision(120));
    let mut ambiguous = fixture(false);
    ambiguous.1.push(ambiguous.1[0].clone());
    assert!(parse(ambiguous, ":1.2".into(), true).is_none());
}

struct Bus(Child);
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Default, Clone)]
struct Mutter {
    kept: Arc<AtomicBool>,
    high: Arc<AtomicBool>,
    verifies: Arc<AtomicU32>,
    applies: Arc<AtomicU32>,
}

type Layout = (i32, i32, f64, u32, bool, Vec<(String, String, Props)>);

#[zbus::interface(name = "org.gnome.Mutter.DisplayConfig")]
impl Mutter {
    #[zbus(property)]
    fn apply_monitors_config_allowed(&self) -> bool {
        true
    }

    fn get_current_state(&self) -> State {
        fixture(self.high.load(SeqCst))
    }

    fn apply_monitors_config(
        &self,
        serial: u32,
        method: u32,
        layouts: Vec<Layout>,
        properties: Props,
    ) -> zbus::fdo::Result<()> {
        let fail = || zbus::fdo::Error::Failed("configuration changed".into());
        let [(0, 0, 1.5, 0, true, outputs)] = layouts.as_slice() else {
            return Err(fail());
        };
        let [(connector, id, options)] = outputs.as_slice() else {
            return Err(fail());
        };
        if serial != 12
            || connector != "eDP-1"
            || id != "1080-120"
            || !options.is_empty()
            || number(&properties, "layout-mode", 0) != Some(1)
            || properties.len() != 1
        {
            return Err(fail());
        }
        match method {
            0 => {
                self.verifies.fetch_add(1, SeqCst);
            }
            2 => {
                self.applies.fetch_add(1, SeqCst);
                self.high.store(self.kept.load(SeqCst), SeqCst);
            }
            _ => return Err(fail()),
        }
        Ok(())
    }
}

#[tokio::test]
async fn private_bus_verify_confirm_and_automatic_restoration() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("session.conf");
    fs::write(
        &config,
        include_str!("../../../tests/integration/session.conf").replace("org.owls.Daemon1", "*"),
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
        return;
    }
    let mut bus = Bus(child.unwrap());
    let address = BufReader::new(bus.0.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    assert!(address.starts_with("unix:"));
    let fake = Mutter::default();
    let _server = Builder::address(address.as_str())
        .unwrap()
        .name(SOURCE)
        .unwrap()
        .name(SHELL)
        .unwrap()
        .serve_at(PATH, fake.clone())
        .unwrap()
        .build()
        .await
        .unwrap();
    let client = Builder::address(address.as_str())
        .unwrap()
        .build()
        .await
        .unwrap();
    let panel = load(&client).await.unwrap();
    assert!(panel.writable);
    let mut request = Request::new(Action::Set {
        change: Change {
            kind: KIND.into(),
            device: None,
            value: json!(120),
        },
    });
    let call = async |request: &Request| {
        let conn = Builder::address(address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap();
        execute(
            request,
            Snapshot::default(),
            &panel,
            async |before, hz, preview| apply_on(&conn, before, hz, preview, Duration::ZERO).await,
        )
        .await
    };
    assert_eq!(call(&request).await.code, 11);
    assert_eq!(fake.verifies.load(SeqCst), 0);
    request.dry_run = true;
    let preview = call(&request).await;
    assert!(
        safety::valid_refresh_preview(&request, &preview),
        "{preview:?}"
    );
    assert_eq!(preview.data[0]["confirmation"], CONFIRM);
    assert_eq!(preview.data[0]["actual_hz"], 59.94);
    assert_eq!(fake.verifies.load(SeqCst), 1);
    assert_eq!(fake.applies.load(SeqCst), 0);
    request.dry_run = false;
    request.confirmed = true;
    request.expected_revision = Some(panel.revision(60));
    assert_eq!(call(&request).await.code, 6);
    assert_eq!(fake.applies.load(SeqCst), 0);
    request.expected_revision = Some(preview.snapshot.unwrap().revision);
    let restored = call(&request).await;
    assert_eq!(restored.code, 6);
    assert_eq!(restored.message, RESTORED);
    assert_eq!(fake.applies.load(SeqCst), 1);
    fake.kept.store(true, SeqCst);
    let success = call(&request).await;
    assert!(success.success, "{success:?}");
    assert_eq!(success.data[0]["confirmation"], CONFIRM);
    assert_eq!(success.data[0]["actual_hz"], 119.88);
    assert_eq!(success.snapshot.unwrap().capabilities[0].current, 120);
    assert_eq!(call(&request).await.code, 6);
    assert_eq!(fake.applies.load(SeqCst), 2);
}
