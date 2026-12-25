//! In-memory SDK fixtures only. No environment mutations, listening ports,
//! connections to OpenRGB, hardware lookups or user-session bus calls.
use super::*;
use crate::core::Change;
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

const MODEL: &str = "ROG STRIX B650E-F GAMING WIFI";
const RED: [u8; 4] = [0xff, 0, 0, 0];
const BLUE: [u8; 4] = [0x12, 0x34, 0xab, 0];

fn desktop() -> Snapshot {
    let mut state = Snapshot::default();
    state.device.kind = "desktop".into();
    state.motherboard.model = MODEL.into();
    state.motherboard.vendor = "ASUSTeK Computer Inc.".into();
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

fn string(bytes: &mut Vec<u8>, s: &str) {
    bytes.extend_from_slice(&(s.len() as u16 + 1).to_le_bytes());
    bytes.extend_from_slice(s.as_bytes());
    bytes.push(0);
}

fn mode(index: u32, rgb: [u8; 4]) -> Vec<u8> {
    let (name, value, flags, color_mode, colors) = match index {
        0 => ("Direct", 255u32, 32, 1, 0),
        1 => ("Off", 0, 256, 0, 0),
        2 => ("Static", 1, 320, 2, 1),
        3 => ("Breathing", 2, 320, 2, 1),
        4 => ("Rainbow", 5, 256, 0, 0),
        _ => unreachable!(),
    };
    let mut data = Vec::new();
    string(&mut data, name);
    for word in [
        value, flags, 0, 0, 0, 0, colors, colors, 0, 0, 0, color_mode,
    ] {
        data.extend_from_slice(&word.to_le_bytes());
    }
    data.extend_from_slice(&(colors as u16).to_le_bytes());
    if colors == 1 {
        data.extend_from_slice(&rgb);
    }
    data
}

fn description(active: u32, rgb: [u8; 4]) -> Vec<u8> {
    named(active, rgb, MODEL, "ASUS Aura USB Mainboard Device")
}

fn named(active: u32, rgb: [u8; 4], name: &str, description: &str) -> Vec<u8> {
    let mut data = vec![0; 8];
    for s in [
        name,
        "ASUS",
        description,
        "1.0",
        "secret-serial",
        "HID: private-path",
    ] {
        string(&mut data, s);
    }
    data.extend_from_slice(&5u16.to_le_bytes());
    data.extend_from_slice(&active.to_le_bytes());
    for i in 0..5 {
        data.extend(mode(i, if i == 2 { rgb } else { RED }));
    }
    data.extend_from_slice(&1u16.to_le_bytes());
    string(&mut data, "Aura Mainboard");
    for word in [1u32, 2, 2, 2] {
        data.extend_from_slice(&word.to_le_bytes());
    }
    data.extend_from_slice(&[0, 0, 2, 0]);
    for s in ["Aura Mainboard, LED 1", "Aura Mainboard, LED 2"] {
        string(&mut data, s);
        data.extend_from_slice(&[0; 4]);
    }
    data.extend_from_slice(&[2, 0]);
    data.extend_from_slice(&RED);
    data.extend_from_slice(&RED);
    let len = data.len() as u32;
    data[..4].copy_from_slice(&len.to_le_bytes());
    data
}

fn packet(id: u32, command: u32, body: &[u8]) -> Vec<u8> {
    let mut packet = b"ORGB".to_vec();
    for word in [id, command, body.len() as u32] {
        packet.extend_from_slice(&word.to_le_bytes());
    }
    packet.extend_from_slice(body);
    packet
}

fn greeting() -> Vec<u8> {
    packet(0, 40, &6u32.to_le_bytes())
}

fn scans(descriptors: &[&[u8]]) -> Vec<u8> {
    let mut replies = greeting();
    for bytes in descriptors {
        replies.extend(packet(0, 0, &1u32.to_le_bytes()));
        replies.extend(packet(0, 1, bytes));
    }
    replies
}

async fn run(req: &Request, replies: Vec<u8>) -> (Response, Vec<Vec<u8>>) {
    let (client, mut server) = duplex(32768);
    server.write_all(&replies).await.unwrap();
    server.shutdown().await.unwrap();
    let reply = transact(req, desktop(), Duration::from_secs(1), async { Ok(client) }).await;
    let mut sent = Vec::new();
    server.read_to_end(&mut sent).await.unwrap();
    let mut frames = Vec::new();
    let mut rest = sent.as_slice();
    while !rest.is_empty() {
        let len = u32::from_le_bytes(rest[12..16].try_into().unwrap()) as usize;
        frames.push(rest[..16 + len].to_vec());
        rest = &rest[16 + len..];
    }
    (reply, frames)
}

fn reads_only(frames: &[Vec<u8>]) {
    assert_eq!(frames[0], packet(0, 40, &3u32.to_le_bytes()));
    for frame in frames.iter().skip(1) {
        assert!(
            frame == &packet(0, 50, b"Owls\0")
                || frame == &packet(0, 0, &[])
                || frame == &packet(0, 1, &3u32.to_le_bytes())
                || frame == &packet(1, 1, &3u32.to_le_bytes())
        );
    }
}

#[test]
fn only_physical_strix_desktop_without_existing_owner_is_eligible() {
    let mut s = desktop();
    assert!(supported(&s));
    s.simulated = true;
    assert!(!supported(&s));
    s.simulated = false;
    s.device.kind = "laptop".into();
    assert!(!supported(&s));
    s.device.kind = "desktop".into();
    s.motherboard.vendor = "Other".into();
    assert!(!supported(&s));
    s = desktop();
    attach(&mut s, Err(DISABLED));
    assert!(!supported(&s));
    assert!(
        s.capabilities
            .iter()
            .all(|c| !c.writable && !c.verified && c.condition == DISABLED)
    );
}

#[test]
fn bounded_descriptor_and_positive_board_identification() {
    let bytes = description(2, BLUE);
    let parse = |bytes: &[u8]| Board::parse(0, 1, bytes, MODEL);
    assert!(parse(&bytes).unwrap().is_some());
    for n in 0..bytes.len() {
        let mut short = bytes[..n].to_vec();
        if n >= 4 {
            short[..4].copy_from_slice(&(n as u32).to_le_bytes());
        }
        assert!(parse(&short).is_err());
    }
    for field in [
        "ASUS\0",
        "ASUS Aura USB Mainboard Device",
        "Aura Mainboard\0",
        "Static",
        "HID: ",
    ] {
        let mut bad = bytes.clone();
        let pos = bad
            .windows(field.len())
            .position(|w| w == field.as_bytes())
            .unwrap();
        bad[pos] = b'?';
        assert!(parse(&bad).is_err());
    }
    assert!(Board::parse(0, 1, &bytes, "ROG STRIX B550-F GAMING").is_err());
    assert!(parse(&description(5, RED)).is_err());
    let mut gpu = bytes.clone();
    gpu[4] = 2;
    assert!(parse(&gpu).unwrap().is_none());
    let mut huge = bytes;
    huge[8..10].fill(255);
    assert!(parse(&huge).is_err());
}

#[test]
fn legacy_usb_requires_matching_board_model_and_dedicated_driver_rejects_other_products() {
    let legacy = "ASUS Aura USB Device";
    let dedicated = "ASUS Aura USB Mainboard Device";
    let eligible =
        |name: &str, driver: &str| Board::parse(0, 1, &named(1, RED, name, driver), MODEL).is_ok();
    assert!(eligible(&format!("ASUS {MODEL}"), legacy));
    assert!(eligible("ASUS Aura USB", dedicated));
    assert!(!eligible("ASUS Aura USB", legacy));
    assert!(!eligible("ASUS ROG STRIX Z690-A GAMING WIFI D4", dedicated));
    assert!(!eligible("ASUS Aura Terminal", dedicated));
}

#[test]
fn direct_uniform_and_mixed_colors_are_distinguished() {
    let mut data = description(0, BLUE);
    let parse = |bytes: &[u8]| Board::parse(0, 1, bytes, MODEL).unwrap().unwrap();
    let single = parse(&data);
    assert_eq!(single.color(), "#FF0000");
    assert_eq!(single.effect(), "direct");
    assert_eq!(single.choices(), ["static", "off", "breathing", "rainbow"]);
    let last = data.len() - 4;
    data[last..].copy_from_slice(&BLUE);
    let mixed = parse(&data);
    assert_eq!(mixed.color(), "#1234AB");
    assert!(mixed.color_label().contains("inactive"));
}

#[tokio::test]
async fn preview_binds_every_mode_and_setting_then_commits_one_update() {
    let before = description(1, RED);
    let after = description(2, BLUE);
    let mut req = request(COLOR, "#1234ab");
    req.dry_run = true;
    let (preview, frames) = run(&req, scans(&[&before])).await;
    reads_only(&frames);
    assert!(preview.success, "{}", preview.message);
    assert_eq!(preview.data[0]["previous_effect"], "off");
    assert_eq!(preview.data[0]["desired_effect"], "static");
    let public = serde_json::to_string(&preview).unwrap();
    assert!(!public.contains("secret-serial") && !public.contains("private-path"));
    req.expected_revision = Some(preview.snapshot.unwrap().revision);
    req.confirmed = true;
    req.dry_run = false;
    let (result, frames) = run(&req, scans(&[&before, &before, &after])).await;
    assert!(result.success, "{}", result.message);
    assert_eq!(result.data[0]["actual"], "#1234AB");
    assert_eq!(result.data[0]["status"], "software_readback");
    assert_eq!(result.data[0]["actual_effect"], "static");
    assert_eq!(frames.len(), 9);
    reads_only(&frames[..6]);
    let description = mode(2, BLUE);
    let mut command = (8 + description.len() as u32).to_le_bytes().to_vec();
    command.extend_from_slice(&2u32.to_le_bytes());
    command.extend(description);
    assert_eq!(frames[6], packet(0, 1101, &command));
    assert_eq!(frames[7], packet(0, 0, &[]));
    assert_eq!(frames[8], packet(0, 1, &3u32.to_le_bytes()));

    let (stale, frames) = run(&req, scans(&[&after])).await;
    assert_eq!(stale.code, 6);
    reads_only(&frames);
    if let Action::Set { change } = &mut req.action {
        change.value = json!("#654321");
    }
    let (changed, frames) = run(&req, scans(&[&before])).await;
    assert_eq!(changed.code, 6);
    reads_only(&frames);
}

#[tokio::test]
async fn single_cli_effect_and_software_readback_are_required() {
    let before = description(2, RED);
    for (name, index) in [("off", 1), ("breathing", 3), ("rainbow", 4)] {
        let after = description(index, RED);
        let req = request(EFFECT, name);
        let (result, frames) = run(&req, scans(&[&before, &before, &after])).await;
        assert!(result.success, "{}", result.message);
        assert_eq!(result.data[0]["actual"], name);
        assert_eq!(result.data[0]["software_readback"], true);
        assert_eq!(frames.len(), 9);
        assert_eq!(&frames[6][24..], mode(index, RED));
    }
    let req = request(EFFECT, "off");
    for replies in [
        scans(&[&before, &before, &before]),
        scans(&[&before, &before]),
    ] {
        let (result, frames) = run(&req, replies).await;
        assert_eq!(result.code, 12);
        assert_eq!(
            frames
                .iter()
                .filter(|f| f[8..12] == 1101u32.to_le_bytes())
                .count(),
            1
        );
    }
    let (result, frames) = run(&request(EFFECT, "flashing"), scans(&[&before])).await;
    assert_eq!(result.code, 2);
    reads_only(&frames);
}

#[tokio::test]
async fn same_stored_color_still_turns_the_correct_controller_on() {
    let mut other = description(1, BLUE);
    other[4] = 2; // GPU
    let mut replies = greeting();
    for active in [1, 1, 2] {
        replies.extend(packet(0, 0, &2u32.to_le_bytes()));
        replies.extend(packet(0, 1, &other));
        replies.extend(packet(1, 1, &description(active, RED)));
    }
    let (result, frames) = run(&request(COLOR, "#FF0000"), replies).await;
    assert!(result.success, "{}", result.message);
    assert_eq!(result.data[0]["actual_effect"], "static");
    assert_eq!(frames.len(), 12);
    assert_eq!(&frames[8][4..8], 1u32.to_le_bytes());
    assert_eq!(&frames[8][8..12], 1101u32.to_le_bytes());
    assert_eq!(&frames[8][24..], mode(2, RED));
}

#[tokio::test]
async fn hotplug_ambiguity_and_rebind_abort_before_update() {
    let before = description(2, RED);
    let mut replacement = before.clone();
    let at = replacement
        .windows(12)
        .position(|w| w == b"private-path")
        .unwrap();
    replacement[at] = b'X';
    let mut duplicate = greeting();
    duplicate.extend(packet(0, 0, &2u32.to_le_bytes()));
    duplicate.extend(packet(0, 1, &before));
    duplicate.extend(packet(1, 1, &before));
    let mut hotplug = scans(&[&before]);
    hotplug.extend(packet(0, 100, &[]));
    for replies in [duplicate, hotplug, scans(&[&before, &replacement])] {
        let (result, frames) = run(&request(EFFECT, "off"), replies).await;
        assert_eq!(result.code, 6);
        reads_only(&frames);
    }
}

#[tokio::test]
async fn malformed_headers_oversized_lengths_legacy_protocol_and_timeout() {
    let req = request(EFFECT, "off");
    let mut huge = greeting();
    huge.extend(packet(0, 0, &1u32.to_le_bytes()));
    let mut oversized = packet(0, 1, &[]);
    oversized[12..].fill(255);
    huge.extend(oversized);
    let mut bad_magic = greeting();
    bad_magic[0] = 0;
    let mut too_many = greeting();
    too_many.extend(packet(0, 0, &33u32.to_le_bytes()));
    for replies in [
        bad_magic,
        huge,
        too_many,
        packet(1, 40, &[3, 0, 0, 0]),
        packet(0, 1, &[3, 0, 0, 0]),
    ] {
        let (result, frames) = run(&req, replies).await;
        assert_eq!(result.code, 8);
        reads_only(&frames);
    }
    let (old, frames) = run(&req, packet(0, 40, &2u32.to_le_bytes())).await;
    assert_eq!(old.code, 3);
    reads_only(&frames);
    let (client, _blocked) = duplex(1024);
    let result = transact(&req, desktop(), Duration::from_millis(5), async {
        Ok(client)
    })
    .await;
    assert_eq!(result.code, 9);
}
