//! ASUS USB Aura mainboard protocol, distinct from keyboard HID reports.
//! https://openrgb-wiki.readthedocs.io/en/latest/asus/ASUS-Aura-USB/
//! https://blog.inlart.com/post/openrgb-asus-x570/
use crate::core::{Failure, control::Control};
use std::time::Instant;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux::Device;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Device;

const VID: u16 = 0x0b05;
const PID: u16 = 0x18f3;
const ACCESS: &str = "Cannot open Aura HID. Check device permissions and close other lighting apps";
const AMBIGUOUS: &str = "Multiple Aura motherboard controllers detected";
const IO: &str = "Aura HID communication failed";
const UNSUPPORTED: &str = "Unsupported Aura motherboard lighting layout";
const UNCERTAIN: &str = "Aura lighting may have changed. Check the lights before retrying";
const REPORT: u8 = 0xec;
type Packet = [u8; 65];

pub(crate) trait Transport {
    fn write(&mut self, packet: &Packet) -> Result<(), Failure>;
    /// A timeout is distinct from a broken connection on legacy controllers.
    fn read(&mut self, packet: &mut Packet) -> Result<usize, Failure>;
}

pub(crate) fn open() -> Result<Option<(String, impl Transport)>, Failure> {
    Ok(Device::open()?.map(|d| (d.identity().to_owned(), d)))
}

fn unsupported() -> Failure {
    Failure::new(3, UNSUPPORTED)
}

fn packet(command: u8) -> Packet {
    let mut report = [0; 65];
    report[..2].copy_from_slice(&[REPORT, command]);
    report
}

fn check_time(deadline: Instant) -> Result<(), Failure> {
    if Instant::now() >= deadline {
        return Err(Failure::new(9, "Aura HID query timed out"));
    }
    Ok(())
}

fn query(
    io: &mut impl Transport,
    command: u8,
    deadline: Instant,
) -> Result<Option<Packet>, Failure> {
    check_time(deadline)?;
    io.write(&packet(command))?;
    let mut reply = [0; 65];
    let len = io.read(&mut reply)?;
    if len == 0 && command == 0xb1 {
        return Ok(None);
    }
    if len != reply.len() || reply[..2] != [REPORT, command & 0x7f] {
        return Err(Failure::new(8, IO));
    }
    Ok(Some(reply))
}

#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct Layout {
    firmware: String,
    fixed: u8,
    // Color slots are always in board, ARGB 1, ARGB 2, ... order.
    // Firmware effect channel numbers need not follow that order.
    channels: Vec<u8>,
}

impl Layout {
    pub(crate) fn inspect(io: &mut impl Transport, deadline: Instant) -> Result<Self, Failure> {
        let version = query(io, 0x82, deadline)?.ok_or_else(unsupported)?;
        let firmware = version[2..18].split(|&b| b == 0).next().unwrap_or_default();
        if firmware.len() < 5
            || !firmware.starts_with(b"AU")
            || !firmware
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        {
            return Err(unsupported());
        }
        let firmware = String::from_utf8(firmware.to_vec()).map_err(|_| unsupported())?;
        let table = query(io, 0xb0, deadline)?.ok_or_else(unsupported)?;
        let config = &table[4..];
        let (fixed, addressable) = (config[0x1b], config[2]);
        // A 16-bit mask selects the fixed LEDs (including analog headers)
        // and one color slot per addressable header.
        if fixed == 0 || addressable > 4 || fixed > 16 - addressable {
            return Err(unsupported());
        }
        let mut channels = vec![u8::MAX; 1 + usize::from(addressable)];
        for channel in 0..16 {
            check_time(deadline)?;
            let mut select = packet(0x31);
            select[2] = channel;
            io.write(&select)?;
            let info = query(io, 0xb1, deadline)?;
            if info.is_some_and(|p| p[2] != channel) {
                return Err(unsupported());
            }
            match info.map_or(0, |p| p[3]) {
                // Early 18F3 firmware has no channel directory. It numbers
                // the fixed group first except for the AR32 family.
                0 if channel == 0 => {
                    channels = (0..=addressable).collect();
                    if firmware.starts_with("AULA3-AR32") {
                        channels.rotate_right(1);
                    }
                    break;
                }
                // Some firmware lists one fixed channel per zone. Its first
                // fixed channel controls the whole group in effect mode.
                0x10..=0x1f => {
                    if channels[0] == u8::MAX {
                        channels[0] = channel;
                    }
                }
                kind @ 0x20..=0x2f => {
                    let index = usize::from(kind - 0x20) + 1;
                    let Some(slot) = channels.get_mut(index) else {
                        return Err(unsupported());
                    };
                    if *slot != u8::MAX {
                        return Err(unsupported());
                    }
                    *slot = channel;
                }
                _ => return Err(unsupported()),
            }
            if !channels.contains(&u8::MAX) {
                break;
            }
        }
        if channels.contains(&u8::MAX) {
            return Err(unsupported());
        }
        Ok(Self {
            firmware,
            fixed,
            channels,
        })
    }

    /// Apply runtime effects only. Never change ARGB generation, save flash,
    /// set shutdown lighting, or retry a possibly partial sequence.
    pub(crate) fn apply(
        &self,
        io: &mut impl Transport,
        control: &Control,
        deadline: Instant,
    ) -> Result<(), Failure> {
        let (mode, color) = match control {
            Control::Color(value) => {
                let rgb = value
                    .strip_prefix('#')
                    .filter(|s| s.len() == 6 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                    .ok_or_else(unsupported)?;
                let [_, r, g, b] = u32::from_str_radix(rgb, 16)
                    .map_err(|_| unsupported())?
                    .to_be_bytes();
                (1, Some([r, g, b]))
            }
            Control::Effect(effect) => match effect.as_str() {
                "off" => (0, None),
                "static" => (1, Some([255; 3])),
                "breathing" => (2, Some([255; 3])),
                "flashing" => (3, Some([255; 3])),
                "spectrum_cycle" => (4, None),
                "rainbow" => (5, None),
                _ => return Err(unsupported()),
            },
            _ => return Err(unsupported()),
        };
        check_time(deadline)?;
        let send = |io: &mut _, p: &Packet| {
            check_time(deadline)
                .and_then(|_| Transport::write(io, p))
                .map_err(|_| Failure::new(12, UNCERTAIN))
        };
        let mut start = 0;
        for &channel in &self.channels {
            let mut effect = packet(0x35);
            effect[2] = channel;
            effect[5] = mode;
            send(io, &effect)?;
            if let Some(rgb) = color {
                let end = if start == 0 {
                    usize::from(self.fixed)
                } else {
                    start + 1
                };
                let mut colors = packet(0x36);
                let mask = u16::MAX >> (16 - (end - start)) << start;
                colors[2..4].copy_from_slice(&mask.to_be_bytes());
                colors[5..].as_chunks_mut::<3>().0[start..end].fill(rgb);
                send(io, &colors)?;
                start = end;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
