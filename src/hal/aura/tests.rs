//! Simulated Aura USB reports. No sysfs, device handles or user settings.
use super::*;
use std::{collections::VecDeque, time::Duration};

#[derive(Default)]
struct Hid {
    replies: VecDeque<Vec<u8>>,
    sent: Vec<Packet>,
    fail_at: Option<usize>,
}

impl Transport for Hid {
    fn write(&mut self, packet: &Packet) -> Result<(), Failure> {
        self.sent.push(*packet);
        if self.fail_at == Some(self.sent.len()) {
            return Err(Failure::new(8, IO));
        }
        Ok(())
    }

    fn read(&mut self, packet: &mut Packet) -> Result<usize, Failure> {
        let reply = self.replies.pop_front().expect("unexpected read");
        packet[..reply.len()].copy_from_slice(&reply);
        Ok(reply.len())
    }
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(2)
}

fn frame(prefix: &[u8]) -> Packet {
    let mut report = [0; 65];
    report[..prefix.len()].copy_from_slice(prefix);
    report
}

fn board(fixed: u8, headers: u8, directory: &[u8]) -> Hid {
    let mut table = frame(&[0xec, 0x30]);
    table[6] = headers;
    table[31] = fixed;
    let mut replies = VecDeque::from([frame(b"\xec\x02AUTA0-S072-0101").to_vec(), table.to_vec()]);
    for (i, &kind) in directory.iter().enumerate() {
        replies.push_back(frame(&[0xec, 0x31, i as u8, kind]).to_vec());
    }
    Hid {
        replies,
        ..Default::default()
    }
}

#[test]
fn effect_channels_follow_the_directory_but_rgb_slots_follow_board_order() {
    let mut hid = board(2, 2, &[0x21, 0x10, 0x20]);
    let layout = Layout::inspect(&mut hid, deadline()).unwrap();
    assert_eq!(layout.channels, [1, 2, 0]);
    assert_eq!(
        hid.sent,
        [
            frame(&[0xec, 0x82]),
            frame(&[0xec, 0xb0]),
            frame(&[0xec, 0x31, 0]),
            frame(&[0xec, 0xb1]),
            frame(&[0xec, 0x31, 1]),
            frame(&[0xec, 0xb1]),
            frame(&[0xec, 0x31, 2]),
            frame(&[0xec, 0xb1]),
        ]
    );
    hid.sent.clear();
    layout
        .apply(&mut hid, &Control::Color("#1234AB".into()), deadline())
        .unwrap();
    assert_eq!(
        hid.sent,
        [
            frame(&[0xec, 0x35, 1, 0, 0, 1]),
            frame(&[0xec, 0x36, 0, 3, 0, 0x12, 0x34, 0xab, 0x12, 0x34, 0xab]),
            frame(&[0xec, 0x35, 2, 0, 0, 1]),
            frame(&[0xec, 0x36, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0x12, 0x34, 0xab]),
            frame(&[0xec, 0x35, 0, 0, 0, 1]),
            frame(&[
                0xec, 0x36, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x12, 0x34, 0xab
            ]),
        ]
    );
}

#[test]
fn grouped_effects_use_the_first_fixed_channel_when_firmware_lists_multiple_zones() {
    let mut hid = board(6, 3, &[0x10, 0x11, 0x12, 0x20, 0x21, 0x22]);
    let layout = Layout::inspect(&mut hid, deadline()).unwrap();
    assert_eq!(layout.channels, [0, 3, 4, 5]);
}

#[test]
fn rgb_masks_include_the_last_slot_and_never_wrap() {
    let color = Control::Color("#FFFFFF".into());
    for (fixed, headers, mask) in [(16, 0, [0xff, 0xff]), (15, 1, [0x80, 0])] {
        let mut hid = board(fixed, headers, &[0]);
        let layout = Layout::inspect(&mut hid, deadline()).unwrap();
        hid.sent.clear();
        layout.apply(&mut hid, &color, deadline()).unwrap();
        let last = hid.sent.last().unwrap();
        assert_eq!(last[2..4], mask);
        assert_eq!(&last[50..53], &[255; 3]);
        assert_eq!(&last[53..], &[0; 12]);
    }
    for (fixed, headers) in [(0, 1), (17, 0), (16, 1), (1, 5)] {
        assert!(Layout::inspect(&mut board(fixed, headers, &[]), deadline()).is_err());
    }
}

#[test]
fn runtime_modes_only_send_color_for_single_color_effects() {
    let layout = Layout::inspect(&mut board(1, 0, &[0x10]), deadline()).unwrap();
    for (mode, effect) in [
        (0, "off"),
        (1, "static"),
        (2, "breathing"),
        (3, "flashing"),
        (4, "spectrum_cycle"),
        (5, "rainbow"),
    ] {
        let mut hid = Hid::default();
        layout
            .apply(&mut hid, &Control::Effect(effect.into()), deadline())
            .unwrap();
        let mut expected = vec![frame(&[0xec, 0x35, 0, 0, 0, mode])];
        if matches!(mode, 1..=3) {
            expected.push(frame(&[0xec, 0x36, 0, 1, 0, 255, 255, 255]));
        }
        assert_eq!(hid.sent, expected, "{effect}");
    }
}

#[test]
fn only_a_missing_first_directory_entry_allows_legacy_numbering() {
    for (version, channels) in [
        (b"\xec\x02AUTA0-S072", [0, 1, 2]),
        (b"\xec\x02AULA3-AR32", [2, 0, 1]),
    ] {
        let mut hid = board(2, 2, &[0]);
        hid.replies[0] = frame(version).to_vec();
        hid.replies[2].clear();
        assert_eq!(
            Layout::inspect(&mut hid, deadline()).unwrap().channels,
            channels
        );
    }
    for (reply, length) in [(0, 0), (1, 0), (2, 3), (3, 0)] {
        let mut hid = board(1, 1, &[0x10, 0x20]);
        hid.replies[reply].truncate(length);
        assert!(Layout::inspect(&mut hid, deadline()).is_err());
    }
}

#[test]
fn ambiguous_or_unrelated_replies_never_authorize_lighting_commands() {
    for directory in [
        [0x10, 0x30],
        [0x20, 0x20],
        [0x10, 0x21],
        [0x10, 0],
        [0x30, 0],
    ] {
        let mut hid = board(2, 1, &directory);
        assert!(Layout::inspect(&mut hid, deadline()).is_err());
        assert!(
            hid.sent
                .iter()
                .all(|p| matches!(p[1], 0x82 | 0xb0 | 0x31 | 0xb1))
        );
    }
    for (reply, offset, value) in [(0, 0, 0), (0, 2, b'X'), (0, 4, 0), (1, 1, 0x31), (2, 2, 1)] {
        let mut hid = board(2, 0, &[0x10]);
        hid.replies[reply][offset] = value;
        assert!(Layout::inspect(&mut hid, deadline()).is_err());
    }
}

#[test]
fn a_failed_command_is_never_retried_or_committed() {
    let layout = Layout::inspect(&mut board(1, 1, &[0]), deadline()).unwrap();
    let color = Control::Color("#112233".into());
    let mut hid = Hid::default();
    let expired = layout.apply(&mut hid, &color, Instant::now());
    assert_eq!(expired.unwrap_err().code, 9);
    assert!(hid.sent.is_empty());
    for n in 1..=4 {
        hid.sent.clear();
        hid.fail_at = Some(n);
        let err = layout.apply(&mut hid, &color, deadline()).unwrap_err();
        assert_eq!((err.code, err.message.as_str()), (12, UNCERTAIN));
        assert_eq!(hid.sent.len(), n);
    }
}
