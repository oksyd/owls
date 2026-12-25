//! Validate LHM's hierarchy before accepting labels (which the user can rename).
//! https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/tree/v0.9.4/LibreHardwareMonitorLib/Hardware/Motherboard
use std::collections::{BTreeMap, BTreeSet};

pub struct Hardware {
    pub id: String,
    pub parent: String,
    pub kind: String,
    pub name: String,
}

pub struct Sensor {
    pub id: String,
    pub parent: String,
    pub kind: String,
    pub name: String,
    pub index: u32,
    pub value: f64,
}

#[derive(Debug)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub unit: &'static str,
    pub value: f64,
}

fn board_chip(device: &Hardware) -> bool {
    // EmbeddedController is a child in Motherboard.SubHardware, but inherits
    // Hardware.Parent == null. Only accept this exact EC instance.
    if device.kind == "EmbeddedController" {
        return device.id == "/lpc/ec"
            && device.name == "Embedded Controller"
            && matches!(device.parent.as_str(), "" | "/motherboard");
    }
    if device.kind != "SuperIO" || device.parent != "/motherboard" {
        return false;
    }
    let Some((chip, index)) = device
        .id
        .strip_prefix("/lpc/")
        .and_then(|v| v.split_once('/'))
    else {
        return false;
    };
    let vendor = match chip {
        "nct6791d" | "nct6792d" | "nct6792da" | "nct6793d" | "nct6795d" | "nct6796d"
        | "nct6796dr" | "nct6797d" | "nct6798d" | "nct6799d" | "nct6683d" | "nct6686d"
        | "nct6687d" => "Nuvoton",
        "it8665e" | "it8686e" | "it8688e" | "it8689e" | "it8696e" => "ITE",
        _ => return false,
    };
    matches!(index, "0" | "1")
        && device.name.len() <= 32
        && device
            .name
            .replace('-', "")
            .eq_ignore_ascii_case(&format!("{vendor} {chip}"))
}

fn fan(label: &str) -> bool {
    let base = match label.rsplit_once(" #") {
        Some((name, suffix))
            if suffix.len() <= 2
                && suffix.bytes().all(|b| b.is_ascii_digit())
                && suffix.parse::<u8>().is_ok_and(|v| v <= 32) =>
        {
            name
        }
        _ => label,
    };
    matches!(
        base,
        "fan"
            | "cpu fan"
            | "chassis fan"
            | "system fan"
            | "cpu optional fan"
            | "cpu opt fan"
            | "vrm heat sink fan"
            | "vrm fan"
            | "chipset fan"
            | "pch fan"
    )
}

// SuperIOHardware.cs in the WMI release (0.9.4) explicitly flags these
// divider ratios as incorrect or the rails as potentially not updating.
fn suspect_rail(board: &str, sensor: &Sensor) -> bool {
    if sensor.kind != "Voltage" || sensor.parent == "/lpc/ec" {
        return false;
    }
    match board
        .split_ascii_whitespace()
        .nth(2)
        .unwrap_or_default()
        .to_ascii_uppercase()
        .as_str()
    {
        "X670E-A" | "X670E-E" | "X670E-F" => matches!(sensor.index, 0 | 9),
        "B550-I" | "X570-I" => matches!(sensor.index, 1 | 4),
        _ => false,
    }
}

fn measurement(sensor: &Sensor) -> Option<(&'static str, &'static str)> {
    let v = sensor.value;
    // LHM 0.9.4's WMI Sensor.Update maps null to zero. It cannot distinguish
    // a genuine zero RPM/percent reading from a missing sample.
    if !v.is_finite() || v == 0. || sensor.name.len() > 48 {
        return None;
    }
    let label = sensor.name.to_ascii_lowercase().replace('_', " ");
    let label = label.as_str();
    let pump = matches!(
        label,
        "pump" | "aio pump" | "water pump" | "w pump" | "w pump+"
    );
    match sensor.kind.as_str() {
        "Fan" if (1.0..=30_000.).contains(&v) && pump => Some(("pump", "RPM")),
        "Fan" if (1.0..=30_000.).contains(&v) && fan(label) => Some(("fan", "RPM")),
        "Control" if (0.0..=100.).contains(&v) && (pump || fan(label)) => Some(("duty", "%")),
        "Temperature"
            if (-39.0..=125.).contains(&v)
                && matches!(
                    label,
                    "motherboard"
                        | "cpu"
                        | "cpu core"
                        | "cpu socket"
                        | "chipset"
                        | "vrm"
                        | "pch"
                        | "pch chip"
                        | "pch chip cpu max"
                        | "t sensor"
                        | "t sensor 2"
                        | "water in"
                        | "water out"
                        | "water block in"
                        | "pcie x16"
                ) =>
        {
            Some(("temperature", "°C"))
        }
        "Voltage"
            if (0.0..=16.).contains(&v)
                && matches!(
                    label,
                    "cpu core"
                        | "vcore"
                        | "cpu vcore"
                        | "cpu termination"
                        | "avcc"
                        | "+3v standby"
                        | "+3.3v"
                        | "+5v"
                        | "+12v"
                        | "cmos battery"
                        | "southbridge 2.5v"
                        | "dram"
                        | "vbat"
                ) =>
        {
            Some(("voltage", "V"))
        }
        "Current"
            if (0.0..=500.).contains(&v) && matches!(label, "cpu" | "cpu core" | "cpu current") =>
        {
            Some(("current", "A"))
        }
        _ => None,
    }
}

pub fn collect(
    board: &str,
    devices: &[Hardware],
    sensors: impl Iterator<Item = Sensor>,
) -> Vec<Channel> {
    let mut roots = devices.iter().filter(|hw| hw.kind == "Motherboard");
    let Some(root) = roots.next() else {
        return Vec::new();
    };
    if roots.next().is_some()
        || !root.parent.is_empty()
        || root.id != "/motherboard"
        || !(root.name.eq_ignore_ascii_case(board.trim())
            || root
                .name
                .eq_ignore_ascii_case(&format!("ASUS {}", board.trim())))
    {
        return Vec::new();
    }
    let mut chips = BTreeSet::new();
    for hw in devices.iter().filter(|hw| board_chip(hw)) {
        if !chips.insert(hw.id.as_str()) {
            return Vec::new();
        }
    }
    let mut channels = BTreeMap::new();
    for sensor in sensors {
        if sensor.index > 63
            || !chips.contains(sensor.parent.as_str())
            || suspect_rail(board, &sensor)
        {
            continue;
        }
        let Some((kind, unit)) = measurement(&sensor) else {
            continue;
        };
        if sensor.id
            != format!(
                "{}/{}/{}",
                sensor.parent,
                sensor.kind.to_ascii_lowercase(),
                sensor.index
            )
        {
            continue;
        }
        let id = format!(
            "board.lhm.{}",
            sensor.id.trim_start_matches("/lpc/").replace('/', ".")
        );
        let channel = Channel {
            id,
            name: sensor.name,
            kind,
            unit,
            value: sensor.value,
        };
        if channels.insert(sensor.id, channel).is_some() {
            return Vec::new();
        }
    }
    channels.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOARD: &str = "ROG STRIX B550-I GAMING";
    const CHIP: &str = "/lpc/nct6798d/0";
    const EC: &str = "/lpc/ec";

    fn devices() -> Vec<Hardware> {
        [
            (
                "/motherboard",
                "",
                "Motherboard",
                "ASUS ROG STRIX B550-I GAMING",
            ),
            (CHIP, "/motherboard", "SuperIO", "Nuvoton NCT6798D"),
            (EC, "", "EmbeddedController", "Embedded Controller"),
        ]
        .map(|(id, parent, kind, name)| Hardware {
            id: id.into(),
            parent: parent.into(),
            kind: kind.into(),
            name: name.into(),
        })
        .into()
    }

    fn row(parent: &str, kind: &str, index: u32, name: &str, value: f64) -> Sensor {
        Sensor {
            id: format!("{parent}/{}/{index}", kind.to_ascii_lowercase()),
            parent: parent.into(),
            kind: kind.into(),
            name: name.into(),
            index,
            value,
        }
    }

    #[test]
    fn preserves_lhm_units_and_only_identifies_labelled_pumps() {
        let rows = [
            row(CHIP, "Fan", 4, "AIO Pump", 2010.),
            row(CHIP, "Fan", 1, "Fan #2", 720.),
            row(CHIP, "Control", 4, "AIO Pump", 65.),
            row(CHIP, "Voltage", 3, "+3.3V", 3.31),
            row(EC, "Current", 0, "CPU", 18.),
            row(EC, "Temperature", 1, "VRM", 64.),
        ];
        let result = collect(BOARD, &devices(), rows.into_iter());
        let channels = result
            .iter()
            .map(|c| (c.kind, c.unit, c.value))
            .collect::<Vec<_>>();
        assert_eq!(
            channels,
            [
                ("current", "A", 18.),
                ("temperature", "°C", 64.),
                ("duty", "%", 65.),
                ("fan", "RPM", 720.),
                ("pump", "RPM", 2010.),
                ("voltage", "V", 3.31)
            ]
        );
        assert_eq!(result[4].id, "board.lhm.nct6798d.0.fan.4");
        assert_eq!(result[4].name, "AIO Pump");
    }

    #[test]
    fn rejects_unrelated_hardware_and_ambiguous_sources() {
        let fan = || row(CHIP, "Fan", 1, "CPU Fan", 400.);
        let read = |hardware: &[Hardware]| collect(BOARD, hardware, std::iter::once(fan()));
        let mut hardware = devices();
        assert!(read(&hardware[1..]).is_empty());
        hardware[1].parent = "/gpu/0".into();
        assert!(read(&hardware).is_empty());
        assert!(collect(BOARD, &devices(), [fan(), fan()].into_iter()).is_empty());
        let mut hw = devices();
        hw.extend(devices());
        assert!(read(&hw).is_empty());
        assert!(
            collect(
                "ROG STRIX X570-I GAMING",
                &devices(),
                std::iter::once(fan())
            )
            .is_empty()
        );
        let mut wrong_path = fan();
        wrong_path.index = 2;
        let rows = [
            wrong_path,
            row("/lpc/nct6798d/1", "Fan", 1, "CPU Fan", 500.),
            row("/gpu/0", "Fan", 1, "AIO Pump", 500.),
            row("/lpc/ec/../ec", "Fan", 1, "Water Pump", 500.),
        ];
        assert!(collect(BOARD, &devices(), rows.into_iter()).is_empty());
    }

    #[test]
    fn hides_sentinels_unlabelled_rails_and_untrusted_names() {
        let rows = [
            row(CHIP, "Fan", 0, "CPU Fan", 0.),
            row(CHIP, "Fan", 1, "AIO Pump", 65535.),
            row(CHIP, "Fan", 2, "AIO Pump\n", 500.),
            row(CHIP, "Control", 3, "CPU Fan", 101.),
            row(CHIP, "Control", 1, "LED", 44.),
            row(CHIP, "Voltage", 1, "+5V", 5.),
            row(CHIP, "Voltage", 5, "Voltage #6", 1.2),
            row(EC, "Current", 0, "CPU", f64::INFINITY),
            row(EC, "Current", 1, "Current #1", 20.),
            row(EC, "Temperature", 2, "VRM", f64::NAN),
            row(EC, "Temperature", 1, "T Sensor", -40.),
            row(EC, "Flow", 0, "Water Pump", 55.),
        ];
        assert!(collect(BOARD, &devices(), rows.into_iter()).is_empty());
    }
}
