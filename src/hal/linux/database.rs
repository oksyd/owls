//! Exact kernel hwmon names and standard read-only inputs for each driver.
use Input::{Current, Fan, Power, Temperature, Voltage};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Cpu,
    Motherboard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Temperature,
    Power,
    Fan,
    Voltage,
    Current,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Family {
    Ec,
    Wmi,
    Nuvoton,
    Ite,
}

pub(super) struct Controller {
    pub device: Device,
    names: &'static [&'static str],
    channels: &'static [Input],
    pub strix: Option<Family>,
}

static CONTROLLERS: &[Controller] = &[
    Controller {
        device: Device::Cpu,
        names: &["coretemp", "k10temp", "zenpower"],
        channels: &[Temperature, Power],
        strix: None,
    },
    Controller {
        device: Device::Motherboard,
        names: &["acpitz", "acpi_thermal"],
        channels: &[Temperature],
        strix: None,
    },
    Controller {
        device: Device::Motherboard,
        names: &["asus", "asus_ec_sensors", "thinkpad", "dell_smm"],
        channels: &[Temperature, Fan, Power],
        strix: None,
    },
    // Only verified STRIX boards can use ASUS voltage and current inputs.
    Controller {
        device: Device::Motherboard,
        names: &["asusec"],
        channels: &[Temperature, Fan, Power, Voltage, Current],
        strix: Some(Family::Ec),
    },
    Controller {
        device: Device::Motherboard,
        names: &["asus_wmi_sensors"],
        channels: &[Temperature, Fan, Power, Voltage, Current],
        strix: Some(Family::Wmi),
    },
    // Super I/O wiring varies by board. Chip names alone do not identify
    // voltage scales, pumps or PWM outputs.
    Controller {
        device: Device::Motherboard,
        names: &[
            "nct6106", "nct6116", "nct6126", "nct6775", "nct6776", "nct6779", "nct6791", "nct6792",
            "nct6793", "nct6795", "nct6796", "nct6797", "nct6798", "nct6799",
        ],
        channels: &[Temperature, Fan],
        strix: Some(Family::Nuvoton),
    },
    Controller {
        device: Device::Motherboard,
        names: &[
            "it8603", "it8613", "it8620", "it8628", "it8689", "it87", "it8712", "it8716", "it8718",
            "it8720", "it8721", "it8728", "it8732", "it8771", "it8772", "it8781", "it8782",
            "it8783", "it8786", "it8790", "it8792", "it87952",
        ],
        channels: &[Temperature, Fan],
        strix: Some(Family::Ite),
    },
];

pub(super) fn lookup(driver: &str) -> Option<&'static Controller> {
    CONTROLLERS
        .iter()
        .find(|entry| entry.names.contains(&driver))
}

impl Controller {
    pub fn input<'a>(&self, file: &'a str, strix: bool) -> Option<(&'a str, Input)> {
        let name = file.strip_suffix("_input")?;
        for &kind in self.channels {
            let prefix = match kind {
                Input::Temperature => "temp",
                Input::Power => "power",
                Input::Fan => "fan",
                Input::Current | Input::Voltage if !strix => continue,
                Input::Voltage => "in",
                Input::Current => "curr",
            };
            if let Some(n) = name.strip_prefix(prefix)
                && !n.starts_with('+')
                && (n == "0" && kind == Input::Voltage
                    || !n.starts_with('0') && n.parse::<u32>().is_ok())
            {
                return Some((name, kind));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_exact_names_and_only_approved_channels() {
        let board = lookup("it8689").unwrap();
        assert_eq!(board.device, Device::Motherboard);
        assert_eq!(board.input("fan1_input", true), Some(("fan1", Input::Fan)));
        for name in [
            "in1_input",
            "pwm1",
            "fan1_max",
            "tempX_input",
            "temp+1_input",
            "fan0_input",
            "fan01_input",
            "power1_input",
        ] {
            assert!(board.input(name, true).is_none());
        }
        let ec = lookup("asusec").unwrap();
        assert_eq!(ec.input("in0_input", true), Some(("in0", Input::Voltage)));
        assert_eq!(
            ec.input("curr1_input", true),
            Some(("curr1", Input::Current))
        );
        assert!(ec.input("curr0_input", true).is_none());
        assert!(ec.input("in0_input", false).is_none());
        assert!(lookup("asus").unwrap().input("in0_input", true).is_none());
        assert_eq!(lookup("coretemp").unwrap().device, Device::Cpu);
        for name in ["nvme", "amdgpu", "it87new", "nct", "nct6798_fake"] {
            assert!(lookup(name).is_none());
        }
    }

    #[test]
    fn controller_names_are_unique_and_valid() {
        let mut names = std::collections::BTreeSet::new();
        for entry in CONTROLLERS {
            assert!(!entry.names.is_empty() && !entry.channels.is_empty());
            for &name in entry.names {
                assert!(!name.is_empty());
                assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
                assert!(names.insert(name), "duplicate hwmon name: {name}");
            }
        }
    }

    #[test]
    fn only_asus_board_drivers_offer_strix_voltage_and_current() {
        for entry in CONTROLLERS {
            if entry.strix.is_some() {
                assert_eq!(entry.device, Device::Motherboard);
            }
            for &driver in entry.names {
                let asus = matches!(driver, "asusec" | "asus_wmi_sensors");
                assert_eq!(matches!(entry.strix, Some(Family::Ec | Family::Wmi)), asus);
                for file in ["in0_input", "curr1_input"] {
                    assert!(entry.input(file, false).is_none(), "{driver} {file}");
                    assert_eq!(entry.input(file, true).is_some(), asus, "{driver} {file}");
                }
            }
        }
    }
}
