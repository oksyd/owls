//! The internal ROG keyboard is a USB HID device, independent of ATKACPI.
use super::{
    Capability, Failure, Hardware, Instant, Snapshot, Status, Value,
    commands::{command, command_failure, range},
    graphics, unsupported,
};
use crate::{
    core::safety::ROG_EFFECTS,
    hal::win32::asus::hid::{Aura, Keyboard, Report},
};

pub(in super::super) struct Lighting {
    hardware: Hardware,
    entries: Vec<(Capability, Keyboard)>,
}

// https://github.com/OpenGamingCollective/asusctl/blob/main/rog-aura/data/aura_support.ron
// A supported controller can also be paired with a single-color keyboard.
fn effect_keyboard(board: &str) -> bool {
    if let Some(rgb) = crate::hal::m16_keyboard_rgb(board) {
        return rgb;
    }
    matches!(
        board.to_ascii_uppercase().get(..6),
        Some("GU603V" | "GU605C" | "GU605M")
    )
}

fn color_keyboard(board: &str) -> bool {
    let board = board.to_ascii_uppercase();
    effect_keyboard(&board)
        || [
            "GV601R", "GV604V", "GA402R", "GA402X", "GA403UV", "GA403WR", "GA403WW", "GA503Q",
            "GA503R", "GA605W", "G513I", "G513Q", "G513R", "G614J", "G615LR", "G634J", "G635L",
            "G713P", "G733C", "G733P", "G814J", "G815L", "G834J", "G835L",
        ]
        .iter()
        .any(|name| board.starts_with(name))
}

fn color(value: &Value) -> Option<[u8; 3]> {
    let hex = value.as_str()?.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

impl Lighting {
    pub(in super::super) fn probe(state: &mut Snapshot, allow: bool) -> Option<Self> {
        let hardware = Hardware::identify(state).ok()?;
        let status = if !allow {
            Status::ReadOnly
        } else if !graphics::local_console() {
            Status::Blocked
        } else {
            Status::Available
        };
        let mut entries = Vec::new();
        let lighting = |kind: &str| command(kind, "keyboard", "HID", status, state.timestamp);
        let mut offer = |cap: Capability, keyboard| {
            if cap.writable {
                entries.push((cap.clone(), keyboard));
            }
            state.capabilities.push(cap);
        };
        if let Some(keyboard) = Keyboard::detect(Report::Brightness) {
            let mut cap = lighting("keyboard_backlight");
            range(&mut cap, (0, 3), 1, "");
            offer(cap, keyboard);
        }
        if color_keyboard(&state.motherboard.model)
            && let Some(keyboard) = Keyboard::detect(Report::Color)
        {
            if effect_keyboard(&state.motherboard.model) {
                let mut cap = lighting("rgb_effect");
                cap.choices = ROG_EFFECTS.map(str::to_owned).into();
                offer(cap, keyboard.clone());
            }
            offer(lighting("rgb_color"), keyboard);
        }
        (!entries.is_empty()).then_some(Self { hardware, entries })
    }

    pub(in super::super) fn write(self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        let started = Instant::now();
        let (_, keyboard) = self
            .entries
            .into_iter()
            .find(|(c, _)| c == cap)
            .ok_or_else(unsupported)?;
        self.hardware.check_identity()?;
        if !graphics::local_console() {
            return Err(Failure::new(6, "Run Owls in the active local console"));
        }
        match cap.kind.as_str() {
            "rgb_color" => {
                keyboard.aura(Aura::Static(color(value).ok_or_else(unsupported)?), started)
            }
            "rgb_effect" => {
                let effect = match value.as_str() {
                    Some("white_breathing") => Aura::WhiteBreathing,
                    Some("spectrum_cycle") => Aura::SpectrumCycle,
                    Some("wave") => Aura::Wave,
                    _ => return Err(unsupported()),
                };
                keyboard.aura(effect, started)
            }
            "keyboard_backlight" => {
                let level = value
                    .as_u64()
                    .and_then(|n| u8::try_from(n).ok())
                    .ok_or_else(unsupported)?;
                keyboard.brightness(level, started)
            }
            _ => return Err(unsupported()),
        }
        .map_err(command_failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn brightness_does_not_imply_color_support() {
        for board in ["GU603HE", "gu603hm", "GU603HR", "GU603", "GV302XV"] {
            assert!(!color_keyboard(board));
            assert!(!effect_keyboard(board));
        }
        for board in ["gu603zm", "GU604VI"] {
            assert!(color_keyboard(board));
            assert!(effect_keyboard(board));
        }
    }

    #[test]
    fn colors_require_six_hex_digits() {
        assert_eq!(color(&json!("#00abCD")), Some([0, 171, 205]));
        assert_eq!(color(&json!("abcdef")), None);
        assert_eq!(color(&json!("#+abcde")), None);
    }
}
