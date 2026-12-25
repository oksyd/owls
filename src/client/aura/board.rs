//! ASUS Aura USB Mainboard descriptors. The SDK exposes the controller as
//! a whole, including its populated headers. Never address individual LEDs.
use super::{COLOR, EFFECT, UNSUPPORTED, sdk::malformed};
use crate::core::Failure;

const MOTHERBOARD: u32 = 0;
const LINEAR: u32 = 1;
const PER_LED: u32 = 1 << 5;
const MODE_COLOR: u32 = 1 << 6;
const MANUAL_SAVE: u32 = 1 << 8;
const MAX_LEDS: usize = 4096;
const SELECTABLE: [&str; 4] = ["static", "off", "breathing", "rainbow"];

/// A bounded cursor over one controller reply. No strings from the server
/// are published in diagnostics, including the HID path and serial.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Failure> {
        self.0.split_off(..n).ok_or_else(malformed)
    }

    fn short(&mut self) -> Result<usize, Failure> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()) as usize)
    }

    fn word(&mut self) -> Result<u32, Failure> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn text(&mut self) -> Result<&'a str, Failure> {
        let size = self.short()?;
        if !(1..=1024).contains(&size) {
            return Err(malformed());
        }
        let bytes = self.take(size)?.strip_suffix(&[0]).ok_or_else(malformed)?;
        let s = std::str::from_utf8(bytes).map_err(|_| malformed())?;
        if s.contains(char::is_control) {
            return Err(malformed());
        }
        Ok(s)
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Mode {
    key: &'static str,
    // Preserve the SDK's mode parameters. Only the trailing RGB is editable.
    description: Vec<u8>,
    color: Option<[u8; 4]>,
}

impl Mode {
    fn read(reader: &mut Reader<'_>) -> Result<Self, Failure> {
        let start = reader.0;
        let name = reader.text()?;
        let value = reader.word()?;
        let flags = reader.word()?;
        reader.take(16)?; // speed and brightness bounds
        let bounds = (reader.word()?, reader.word()?);
        reader.take(12)?; // speed, brightness, direction
        let color_mode = reader.word()?;
        let colors = reader.short()?;

        // Values are Aura firmware mode identifiers, not SDK array indices.
        // Other supported firmware modes may be active but are not offered.
        let (key, expected) = match (name, value) {
            ("Direct", 255) => ("direct", PER_LED),
            ("Off", 0) => ("off", 0),
            ("Static", 1) => ("static", MODE_COLOR),
            ("Breathing", 2) => ("breathing", MODE_COLOR),
            ("Flashing", 3) => ("flashing", MODE_COLOR),
            ("Spectrum Cycle", 4) => ("spectrum_cycle", 0),
            ("Rainbow", 5) => ("rainbow", 0),
            ("Chase Fade", 7) => ("chase_fade", MODE_COLOR),
            ("Chase", 9) => ("chase", MODE_COLOR),
            _ => return Err(Failure::new(3, UNSUPPORTED)),
        };
        let valid = match expected {
            MODE_COLOR => color_mode == 2 && colors == 1 && bounds == (1, 1),
            PER_LED => color_mode == 1 && colors == 0,
            _ => color_mode == 0 && colors == 0,
        };
        if !valid || flags & !MANUAL_SAVE != expected {
            return Err(malformed());
        }
        let description = start[..start.len() - reader.0.len()].to_vec();
        let color = if colors == 1 {
            Some(reader.word()?.to_le_bytes())
        } else {
            None
        };
        Ok(Self {
            key,
            description,
            color,
        })
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Board {
    pub id: u32,
    count: u32,
    identity: Vec<u8>,
    modes: Vec<Mode>,
    active: usize,
    leds: Vec<u8>,
}

impl Board {
    pub(super) fn parse(
        id: u32,
        count: u32,
        bytes: &[u8],
        model: &str,
    ) -> Result<Option<Self>, Failure> {
        let mut reader = Reader(bytes);
        if reader.word()? as usize != bytes.len() {
            return Err(malformed());
        }
        if reader.word()? != MOTHERBOARD {
            return Ok(None);
        }
        let name = reader.text()?.trim();
        let vendor = reader.text()?;
        let description = reader.text()?;
        let _version = reader.text()?;
        let _serial = reader.text()?;
        let location = reader.text()?;
        let upper = name.to_ascii_uppercase();
        let product = upper.strip_prefix("ASUS ").unwrap_or(&upper);
        let model_match = product.eq_ignore_ascii_case(model.trim());
        // The older generic USB driver is also used for non-board products.
        // Require a literal DMI match in that case, as well as the fixed zone.
        let identified = match description {
            "ASUS Aura USB Mainboard Device" => {
                model_match
                    || matches!(
                        product,
                        "AURA USB"
                            | "AURA USB MAINBOARD"
                            | "AURA USB MOTHERBOARD"
                            | "AURA MAINBOARD"
                    )
            }
            "ASUS Aura USB Device" => model_match,
            _ => false,
        };
        if vendor != "ASUS"
            || !identified
            || !location
                .strip_prefix("HID: ")
                .is_some_and(|s| !s.trim().is_empty())
        {
            return Err(Failure::new(3, UNSUPPORTED));
        }
        let mut identity = bytes[..bytes.len() - reader.0.len()].to_vec();
        let length = reader.short()?;
        let active = reader.word()? as usize;
        if length > 32 || active >= length {
            return Err(malformed());
        }
        let mut modes = Vec::new();
        for _ in 0..length {
            let mode = Mode::read(&mut reader)?;
            if modes.iter().any(|m: &Mode| m.key == mode.key) {
                return Err(malformed());
            }
            modes.push(mode);
        }
        if !modes.iter().any(|m| m.key == "static") || !modes.iter().any(|m| m.key == "off") {
            return Err(Failure::new(3, UNSUPPORTED));
        }

        let topology = reader.0;
        let zones = reader.short()?;
        if !(1..=32).contains(&zones) {
            return Err(malformed());
        }
        let mut onboard = false;
        let mut total = 0;
        for _ in 0..zones {
            let zone = reader.text()?;
            let kind = reader.word()?;
            let min = reader.word()?;
            let max = reader.word()?;
            let n = reader.word()?;
            if kind != LINEAR
                || reader.short()? != 0
                || !(min..=max).contains(&n)
                || max as usize > MAX_LEDS
            {
                return Err(malformed());
            }
            if zone == "Aura Mainboard" && n != 0 && min == max {
                onboard = true;
            }
            total += n as usize;
        }
        if !onboard {
            return Err(Failure::new(3, UNSUPPORTED));
        }
        if total > MAX_LEDS || reader.short()? != total {
            return Err(malformed());
        }
        for _ in 0..total {
            reader.text()?;
            reader.word()?; // private LED identifier
        }
        if reader.short()? != total || reader.0.len() != total * 4 {
            return Err(malformed());
        }
        identity.extend_from_slice(&topology[..topology.len() - reader.0.len()]);
        Ok(Some(Self {
            id,
            count,
            identity,
            modes,
            active,
            leds: reader.0.to_vec(),
        }))
    }

    pub(super) fn effect(&self) -> &'static str {
        self.modes[self.active].key
    }

    pub(super) fn choices(&self) -> Vec<String> {
        SELECTABLE
            .into_iter()
            .filter(|key| self.modes.iter().any(|m| m.key == *key))
            .map(String::from)
            .collect()
    }

    fn uniform(&self) -> Option<[u8; 4]> {
        if self.effect() == "direct" {
            let first = &self.leds[..3];
            return self
                .leds
                .as_chunks::<4>()
                .0
                .iter()
                .all(|rgb| &rgb[..3] == first)
                .then(|| [first[0], first[1], first[2], 0]);
        }
        self.modes[self.active].color
    }

    fn configured_color(&self) -> [u8; 4] {
        self.uniform().unwrap_or_else(|| {
            self.modes
                .iter()
                .find(|m| m.key == "static")
                .and_then(|mode| mode.color)
                .expect("static color checked on input")
        })
    }

    pub(super) fn color(&self) -> String {
        let [r, g, b, _] = self.configured_color();
        format!("#{r:02X}{g:02X}{b:02X}")
    }

    pub(super) fn color_label(&self) -> &'static str {
        if self.uniform().is_some() {
            "Uniform mode color"
        } else {
            "Stored Static color, currently inactive"
        }
    }

    pub(super) fn target(&self, kind: &str, value: &str) -> Result<Self, Failure> {
        let invalid = || Failure::new(2, "Unsupported Aura lighting setting");
        let key = match kind {
            COLOR => "static",
            EFFECT if SELECTABLE.contains(&value) => value,
            _ => return Err(invalid()),
        };
        let mut next = self.clone();
        next.active = self
            .modes
            .iter()
            .position(|m| m.key == key)
            .ok_or_else(invalid)?;
        if let Some(color) = &mut next.modes[next.active].color {
            let rgb = if kind == COLOR {
                let digits = value
                    .strip_prefix('#')
                    .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or_else(invalid)?;
                let [_, r, g, b] = u32::from_str_radix(digits, 16)
                    .map_err(|_| invalid())?
                    .to_be_bytes();
                [r, g, b, 0]
            } else {
                self.configured_color()
            };
            color[..3].copy_from_slice(&rgb[..3]);
        }
        Ok(next)
    }

    pub(super) fn payload(&self) -> Vec<u8> {
        let mode = &self.modes[self.active];
        let mut packet = vec![0; 4];
        packet.extend_from_slice(&(self.active as u32).to_le_bytes());
        packet.extend_from_slice(&mode.description);
        if let Some(color) = mode.color {
            packet.extend_from_slice(&color);
        }
        let size = packet.len() as u32;
        packet[..4].copy_from_slice(&size.to_le_bytes());
        packet
    }
}
