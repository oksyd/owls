//! Prefer readable multicolor LEDs. The WMI fallback is an explicit,
//! temporary command with no readback, automatic replay or BIOS save.
use super::{Interfaces, KEYBOARD, Linux, PLATFORM, issue, read, wmi_driver};
use rustix::fs::{Access, access};
use std::{fs, io, os::unix::fs::MetadataExt, path::Path};

/// hid-asus registers the keyboard LED below the ASUS USB HID device.
pub(crate) fn hid_keyboard(dir: &Path) -> bool {
    let Ok(device) = dir.join("device").canonicalize() else {
        return false;
    };
    let Ok(info) = fs::read_to_string(device.join("uevent")) else {
        return false;
    };
    info.lines()
        .any(|line| line.starts_with("HID_ID=0003:00000B05:"))
        && super::link(&device.join("driver")).as_deref() == Some("asus")
        && dir
            .canonicalize()
            .is_ok_and(|p| p == device.join("leds/asus::kbd_backlight"))
}

#[derive(PartialEq, Eq)]
pub(crate) struct Keyboard {
    pub idle: bool,
    pub permitted: bool,
    channels: Option<Channels>,
    identity: (u64, u64),
}

#[derive(PartialEq, Eq)]
struct Channels {
    order: [usize; 3],
    rgb: [u8; 3],
}

impl Keyboard {
    pub fn probe(interfaces: &Interfaces<'_>) -> Option<Self> {
        let root = &interfaces.kernel.root;
        let led = root.join(KEYBOARD);
        let dir = led.canonicalize().ok()?;
        let wmi = wmi_driver(&led.join("device"))
            && (dir == led || dir == root.join(PLATFORM).join("leds/asus::kbd_backlight"));
        if !dir.starts_with(root) || !(wmi || hid_keyboard(&led)) {
            return None;
        }
        let path = led.join("multi_intensity");
        let (meta, channels) = match path.symlink_metadata() {
            Ok(meta) if meta.is_file() => (meta, Some(Self::channels(&led)?)),
            Err(err) if wmi && err.kind() == io::ErrorKind::NotFound => {
                // asus-wmi.c kbd_rgb_mode_store accepts exactly six integers.
                if read(led.join("kbd_rgb_mode_index"))? != "cmd mode red green blue speed" {
                    return None;
                }
                let meta = led.join("kbd_rgb_mode").symlink_metadata().ok()?;
                if !meta.is_file() || meta.mode() & 0o444 != 0 {
                    return None;
                }
                (meta, None)
            }
            _ => return None,
        };
        let target = if channels.is_some() {
            path
        } else {
            led.join("kbd_rgb_mode")
        };
        let trigger = led.join("trigger");
        let idle = interfaces.stable()
            && (!trigger.try_exists().ok()?
                || read(trigger)?.split_whitespace().any(|t| t == "[none]"));
        Some(Self {
            idle,
            permitted: meta.mode() & 0o222 != 0 && access(&target, Access::WRITE_OK).is_ok(),
            channels,
            identity: (meta.dev(), meta.ino()),
        })
    }

    fn channels(led: &Path) -> Option<Channels> {
        let index = read(led.join("multi_index"))?;
        let names = index.split_whitespace().collect::<Vec<_>>();
        if names.len() != 3 {
            return None;
        }
        let find = |color: &str| names.iter().position(|&v| v == color);
        let order = [find("red")?, find("green")?, find("blue")?];
        let channels = |key| -> Option<[u8; 3]> {
            read(led.join(key))?
                .split_whitespace()
                .map(str::parse::<u8>)
                .collect::<Result<Vec<_>, _>>()
                .ok()?
                .try_into()
                .ok()
        };
        // Advertise an exact #RRGGBB round-trip only for 8-bit channels.
        if led.join("multi_max_intensity").try_exists().ok()? {
            if channels("multi_max_intensity")? != [255; 3] {
                return None;
            }
        } else if super::number(led.join("max_brightness")) != Some(255) {
            return None;
        }
        let values = channels("multi_intensity")?;
        Some(Channels {
            order,
            rgb: order.map(|i| values[i]),
        })
    }

    pub fn color(&self) -> Option<String> {
        let [r, g, b] = self.channels.as_ref()?.rgb;
        Some(format!("#{r:02X}{g:02X}{b:02X}"))
    }

    pub fn parse(text: &str) -> Option<[u8; 3]> {
        let hex = text.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
        Some([r, g, b])
    }

    pub fn apply(&self, kernel: &Linux, rgb: [u8; 3]) -> io::Result<()> {
        if !self.idle || !self.permitted {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let fresh = || Self::probe(&Interfaces::new(kernel));
        if fresh().as_ref() != Some(self) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let Some(channels) = &self.channels else {
            let [r, g, b] = rgb;
            // Command 0 sets runtime color. Never issue command 1 (BIOS save).
            return issue(
                &kernel.root.join(KEYBOARD).join("kbd_rgb_mode"),
                self.identity,
                &format!("0 0 {r} {g} {b} 1\n"),
                None,
            );
        };
        let mut values = [0; 3];
        for (index, intensity) in channels.order.into_iter().zip(rgb) {
            values[index] = intensity;
        }
        let [a, b, c] = values;
        issue(
            &kernel.root.join(KEYBOARD).join("multi_intensity"),
            self.identity,
            &format!("{a} {b} {c}\n"),
            None,
        )?;
        let mut updated = fresh().ok_or(io::ErrorKind::InvalidData)?;
        let after = updated
            .channels
            .as_mut()
            .ok_or(io::ErrorKind::InvalidData)?;
        if after.rgb != rgb {
            return Err(io::ErrorKind::InvalidData.into());
        }
        after.rgb = channels.rgb;
        if updated != *self {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
}
