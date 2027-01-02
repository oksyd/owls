//! In-process fixtures only. No USB devices, permissions or environment changes.
use super::*;
use crate::core::Change;

fn desktop() -> Snapshot {
    let mut state = Snapshot::default();
    state.device.kind = "desktop".into();
    state.motherboard.model = "ROG STRIX X000-A GAMING WIFI II".into();
    state.motherboard.vendor = "ASUSTeK Computer Inc.".into();
    state.service = "local".into();
    state
}

fn request(kind: &str, value: &str) -> Request {
    Request::new(Action::Set {
        change: Change {
            kind: kind.into(),
            device: Some(DEVICE.into()),
            value: json!(value),
        },
    })
}

#[derive(Default)]
struct Controller {
    fixed: u8,
    command: u8,
    effects: Vec<u8>,
}

impl Transport for Controller {
    fn write(&mut self, report: &[u8; 65]) -> Result<(), Failure> {
        self.command = report[1];
        match self.command {
            0x82 | 0xb0 | 0x31 | 0xb1 => {}
            0x35 => self.effects.push(report[5]),
            0x36 => assert_eq!(&report[5..8], &[0x12, 0x34, 0xab]),
            _ => panic!("unexpected Aura command"),
        }
        Ok(())
    }

    fn read(&mut self, report: &mut [u8; 65]) -> Result<usize, Failure> {
        report[..2].copy_from_slice(&[0xec, self.command & 0x7f]);
        match self.command {
            0x82 => report[2..7].copy_from_slice(b"AULA3"),
            0xb0 => report[31] = self.fixed,
            0xb1 => report[3] = 0x10,
            _ => panic!("unexpected Aura query"),
        }
        Ok(report.len())
    }
}

impl Controller {
    fn run(&mut self, req: &Request, path: &str) -> Result<Response, Failure> {
        let mut state = desktop();
        let mut response = execute(
            req,
            &mut state,
            path,
            self,
            Instant::now() + Duration::from_secs(2),
        )?;
        response.snapshot = Some(state);
        Ok(response)
    }
}

#[test]
fn discovery_requires_a_real_strix_desktop_and_no_existing_provider() {
    let mut state = desktop();
    assert!(supported(&state));
    state.simulated = true;
    assert!(!supported(&state));
    state.simulated = false;
    state.device.kind = "laptop".into();
    assert!(!supported(&state));
    let mut state = desktop();
    state.motherboard.vendor = "Other".into();
    assert!(!supported(&state));
    let mut state = desktop();
    attach(&mut state, None);
    assert!(!supported(&state));
    assert_eq!(state.capabilities.len(), 2);
    for cap in &state.capabilities {
        assert!(safety::aura(cap) && safety::asus_command(cap));
        assert!(cap.writable && cap.current.is_null() && !cap.readable);
        assert!(crate::core::guidance::can_control(&state, cap));
    }
    let mut state = desktop();
    attach(&mut state, Some(&Failure::new(4, "Access denied")));
    assert!(
        state
            .capabilities
            .iter()
            .all(|c| c.status == Status::PermissionDenied && !c.writable && c.choices.is_empty())
    );
}

#[test]
fn only_confirmation_of_the_same_request_and_layout_sends_effects() {
    let mut io = Controller {
        fixed: 3,
        ..Default::default()
    };
    let mut req = request("rgb_color", "#1234ab");
    req.confirmed = true;
    assert_eq!(io.run(&req, "private-port").unwrap().code, 11);
    req.dry_run = true;
    let preview = io.run(&req, "private-port").unwrap();
    let Action::Set { change } = &req.action else {
        unreachable!()
    };
    let state = preview.snapshot.as_ref().unwrap();
    assert!(preview.success && safety::matches_change_preview(state, change, &preview.data[0]));
    assert_eq!(preview.data[0]["desired"], "#1234AB");
    assert!(
        !serde_json::to_string(&preview)
            .unwrap()
            .contains("private-port")
    );
    req.expected_revision = Some(state.revision);
    req.dry_run = false;
    assert_eq!(io.run(&req, "replacement").unwrap_err().code, 6);
    io.fixed = 2;
    assert_eq!(io.run(&req, "private-port").unwrap_err().code, 6);
    io.fixed = 3;
    let mut other = req.clone();
    other.action = request("rgb_effect", "rainbow").action;
    assert_eq!(io.run(&other, "private-port").unwrap_err().code, 6);
    assert!(io.effects.is_empty());
    let reply = io.run(&req, "private-port").unwrap();
    assert_eq!(io.effects, [1]);
    assert_eq!(reply.outcome(), Outcome::AcceptedWithoutReadback);
    assert!(reply.data[0]["actual"].is_null() && reply.data[0]["command"] == true);
}

#[test]
fn previews_bind_white_presets_and_reject_changed_confirmation_text() {
    let mut io = Controller {
        fixed: 3,
        ..Default::default()
    };
    for effect in [
        "off",
        "static",
        "breathing",
        "flashing",
        "spectrum_cycle",
        "rainbow",
    ] {
        let mut req = request("rgb_effect", effect);
        req.dry_run = true;
        let mut reply = io.run(&req, "port").unwrap();
        let Action::Set { change } = &req.action else {
            unreachable!()
        };
        let state = reply.snapshot.as_ref().unwrap();
        let row = &mut reply.data[0];
        assert_eq!(
            row["confirmation"].as_str().unwrap().contains("white"),
            matches!(effect, "static" | "breathing" | "flashing")
        );
        assert!(safety::matches_change_preview(state, change, row));
        row["confirmation"] = json!("");
        assert!(!safety::matches_change_preview(state, change, row));
    }
    assert!(io.effects.is_empty());
}

#[test]
fn invalid_or_keyboard_only_effects_are_rejected_before_any_usb_io() {
    let mut io = Controller::default();
    for (kind, value) in [
        ("rgb_effect", "wave"),
        ("rgb_effect", "direct"),
        ("rgb_color", "#123"),
    ] {
        assert_eq!(io.run(&request(kind, value), "port").unwrap_err().code, 2);
    }
    assert_eq!(io.command, 0);
}
