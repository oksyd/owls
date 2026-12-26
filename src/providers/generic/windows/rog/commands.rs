//! Single-use commands. Neither the last request nor a firmware presence
//! flag is a measurement. Only the engine may acknowledge these requests.
use super::{
    Capability, Error, Failure, Hardware, Instant, Sci, Snapshot, Status, Value, graphics,
    unsupported,
};
use crate::hal::win32::{
    self,
    asus::{
        Command, Limit,
        hid::{Keyboard, Report},
    },
    battery,
};

enum Target {
    Firmware(Command),
    Lighting(Keyboard),
}

#[derive(Default)]
pub(super) struct Commands {
    battery: String,
    ac: Option<bool>,
    entries: Vec<(Capability, Target)>,
}

fn command(kind: &str, device: &str, source: &str, status: Status, timestamp: u64) -> Capability {
    let key = if matches!(
        kind,
        "cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target"
    ) {
        device
    } else {
        kind
    };
    Capability {
        id: format!("asus.{key}"),
        kind: kind.into(),
        device: device.into(),
        source: source.into(),
        controller: "asus-sci".into(),
        verified: true,
        writable: status == Status::Available,
        persistence: "command".into(),
        updated_at: timestamp,
        status,
        ..Default::default()
    }
}

fn range(cap: &mut Capability, (min, max): (i64, i64), step: i64, unit: &str) {
    cap.min = Some(min);
    cap.max = Some(max);
    cap.step = Some(step);
    cap.unit = unit.into();
}

fn physical_pack(id: &str) -> bool {
    id.strip_prefix("battery-")
        .is_some_and(|key| key.len() == 16 && key.bytes().all(|b| b.is_ascii_hexdigit()))
}

// asusctl aura_support.ron lists these keyboards with full-color basic
// effects. Do not infer RGB support from a brightness report on a Flow X13.
fn color_keyboard(board: &str) -> bool {
    let board = board.to_ascii_uppercase();
    [
        "GU603H", "GU603V", "GU603Z", "GU604V", "GU605C", "GU605M", "GV601R", "GV604V", "GA402R",
        "GA402X", "GA403UV", "GA403WR", "GA403WW", "GA503Q", "GA503R", "GA605W", "G513I", "G513Q",
        "G513R", "G614J", "G615LR", "G634J", "G635L", "G713P", "G733C", "G733P", "G814J", "G815L",
        "G834J", "G835L",
    ]
    .iter()
    .any(|name| board.starts_with(name))
}

pub(super) fn publish(state: &mut Snapshot, sci: &Sci) -> Commands {
    let [pack] = state.batteries.as_slice() else {
        return Commands::default();
    };
    if !physical_pack(&pack.id) {
        return Commands::default();
    }
    let ac = state.ac_connected;
    let mut commands = Commands {
        battery: pack.id.clone(),
        ac,
        entries: Vec::new(),
    };
    let timestamp = state.timestamp;
    let board = &state.motherboard.model;
    let api = &sci.interface;
    let mut offer = |cap: Capability, target| {
        if cap.writable {
            commands.entries.push((cap.clone(), target));
        }
        state.capabilities.push(cap);
    };
    let firmware =
        |kind: &str, device: &str| command(kind, device, "ATKACPI", sci.status, timestamp);
    if api.supports(Command::ChargeLimit)
        && battery::primary().is_some_and(|(primary, _)| primary.id == pack.id)
    {
        let mut cap = firmware("battery_charge_limit", &pack.id);
        range(&mut cap, (60, 100), 20, "%");
        offer(cap, Target::Firmware(Command::ChargeLimit));
    }
    if ac.is_some() && api.supports(Command::Thermal) {
        let mut cap = firmware("thermal_profile", "system");
        cap.choices = vec!["silent".into(), "balanced".into()];
        if ac == Some(true) {
            cap.choices.push("turbo".into());
        }
        offer(cap, Target::Firmware(Command::Thermal));
    }
    if ac == Some(true) && api.external_gpu() == Ok(false) {
        let nvidia = state.gpu.iter().any(|gpu| {
            gpu.vendor.to_ascii_lowercase().contains("nvidia")
                && !gpu.driver.is_empty()
                && gpu.state != "unavailable"
        });
        for limit in Limit::for_board(board) {
            let cmd = Command::Power(limit);
            if (limit.nvidia() && !nvidia) || !api.supports(cmd) {
                continue;
            }
            let mut cap = firmware(limit.kind(), limit.device());
            let unit = if limit.kind() == "gpu_temperature_target" {
                "°C"
            } else {
                "W"
            };
            range(&mut cap, limit.bounds(), 1, unit);
            offer(cap, Target::Firmware(cmd));
        }
    }
    if !super::keyboard(&state.device.model, board) {
        let lighting = |kind: &str| command(kind, "keyboard", "HID", sci.status, timestamp);
        if let Some(hid) = Keyboard::detect(Report::Brightness) {
            let mut cap = lighting("keyboard_backlight");
            range(&mut cap, (0, 3), 1, "");
            offer(cap, Target::Lighting(hid));
        }
        if color_keyboard(board)
            && let Some(hid) = Keyboard::detect(Report::Color)
        {
            offer(lighting("rgb_color"), Target::Lighting(hid));
        }
    }
    commands
}

fn integer(value: &Value) -> Result<u32, Failure> {
    value
        .as_u64()
        .and_then(|n| n.try_into().ok())
        .ok_or_else(unsupported)
}

fn color(value: &Value) -> Option<[u8; 3]> {
    let hex = value.as_str()?.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

fn thermal(value: &Value, ac: Option<bool>) -> Result<u32, Failure> {
    match (value.as_str(), ac) {
        (Some("balanced"), Some(_)) => Ok(0),
        (Some("turbo"), Some(true)) => Ok(1),
        (Some("silent"), Some(_)) => Ok(2),
        _ => Err(unsupported()),
    }
}

fn internal_nvidia() -> bool {
    let Some(adapters) = graphics::adapters(graphics::Clients::Skip) else {
        return false;
    };
    if adapters.iter().any(|gpu| gpu.detachable) {
        return false;
    }
    let mut discrete = adapters.iter().filter(|gpu| !gpu.integrated);
    let Some(gpu) = discrete.next() else {
        return false;
    };
    discrete.next().is_none()
        && win32::devices::graphics().iter().any(|device| {
            matches!(device.pci, Some((0x10de, _)))
                && device.state == win32::devices::State::Started
                && !device.version.is_empty()
                && gpu.id == format!("gpu-{}", device.key)
        })
}

impl Commands {
    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn write(
        self,
        hardware: &Hardware,
        cap: &Capability,
        value: &Value,
        started: Instant,
    ) -> Result<(), Failure> {
        let (_, target) = self
            .entries
            .into_iter()
            .find(|(c, _)| c == cap)
            .ok_or_else(unsupported)?;
        let api = hardware.validate(true)?;
        let changed = || Failure::new(6, "ASUS setting changed or expired. Preview again");
        // RSOC has no slot selector. A second interface, including a UPS,
        // or an anonymous pack makes that command ambiguous.
        let same_battery = if matches!(target, Target::Firmware(Command::ChargeLimit)) {
            battery::primary().is_some_and(|(pack, _)| pack.id == self.battery)
        } else {
            let packs = battery::enumerate();
            matches!(packs.packs.as_slice(), [pack] if pack.id == self.battery)
        };
        if !same_battery {
            return Err(changed());
        }
        if let Target::Firmware(Command::Power(limit)) = target
            && (self.ac != Some(true)
                || (limit.nvidia() && !internal_nvidia())
                || api.external_gpu() != Ok(false))
        {
            return Err(changed());
        }
        if !graphics::local_console() || win32::power().ac != self.ac {
            return Err(changed());
        }
        match target {
            Target::Firmware(cmd) => {
                let selected = if cmd == Command::Thermal {
                    thermal(value, self.ac)?
                } else {
                    integer(value)?
                };
                api.submit(cmd, selected, started)
            }
            Target::Lighting(hid) if cap.kind == "rgb_color" => {
                hid.color(color(value).ok_or_else(unsupported)?, started)
            }
            Target::Lighting(hid) => hid.brightness(
                integer(value)?.try_into().map_err(|_| unsupported())?,
                started,
            ),
        }
        .map_err(|error| match error {
            Error::Changed => changed(),
            Error::Denied => Failure::new(4, "ASUS device access denied"),
            Error::Rejected => Failure::new(3, "ASUS device rejected the command"),
            _ => Failure::new(
                12,
                "ASUS setting could not be verified. Check the hardware before retrying",
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn commands_never_claim_readback_or_rollback() {
        let cap = command(
            "cpu_power_limit",
            "ppt_pl1_spl",
            "ATKACPI",
            Status::Available,
            0,
        );
        assert_eq!(cap.id, "asus.ppt_pl1_spl");
        assert_eq!(cap.persistence, "command");
        assert!(cap.writable && cap.verified);
        assert!(cap.current.is_null() && !cap.readable && !cap.restorable);
        assert!(!command("thermal_profile", "system", "ATKACPI", Status::Blocked, 0).writable);
    }

    #[test]
    fn only_known_pack_and_supported_power_source() {
        assert!(physical_pack("battery-0123456789abcdef"));
        assert!(!physical_pack("battery-total"));
        assert_eq!(thermal(&json!("turbo"), Some(true)).unwrap(), 1);
        assert!(thermal(&json!("turbo"), Some(false)).is_err());
        assert!(thermal(&json!("silent"), None).is_err());
        assert!(thermal(&json!(1), Some(true)).is_err());
    }

    #[test]
    fn brightness_does_not_imply_color_support() {
        assert!(!color_keyboard("GV302XV"));
        assert!(color_keyboard("GU604VI"));
        assert_eq!(color(&json!("#00abCD")), Some([0, 171, 205]));
        assert_eq!(color(&json!("abcdef")), None);
        assert_eq!(color(&json!("#+abcde")), None);
    }
}
