//! Fixed ROG SCI endpoints. Sources for DSTS ranges, units, generations
//! and masks are Linux asus-wmi.c and G-Helper HardwareControl.cs,
//! AsusACPI.cs and Display/ScreenControl.cs. No raw endpoint input.
use super::{Error, Interface, READ, SET};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Feature {
    Overdrive = 0x0005_0019,
    AutomaticBrightness = 0x0005_002a,
    MiniLed = 0x0005_001e,
    MiniLed2024 = 0x0005_002e,
    Keyboard = 0x0005_0021,
    Lightbar = 0x0005_0025,
    // Linux asus-wmi.c uses the DSTS presence/status bits and writes
    // boolean DEVS arguments for these three notebook settings.
    BootSound = 0x0013_0022,
    McuPowersave = 0x0012_00e2,
    LidResume = 0x0012_0031,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setting {
    pub feature: Feature,
    pub current: u32,
}

impl Feature {
    pub fn maximum(self) -> u32 {
        match self {
            Self::Keyboard => 3,
            Self::MiniLed2024 => 2,
            _ => 1,
        }
    }

    fn read_value(self, value: u32) -> Option<u32> {
        let current = match self {
            // The newer firmware reports weak/strong/off. Expose the
            // same off/normal/strong ordering as Linux mini_led_mode.
            Self::MiniLed2024 => *[1, 2, 0].get(value as usize)?,
            Self::Keyboard => {
                // Environmental brightness 0..2 occupies bits 8..10.
                // Unknown/unsupported (including 0x8000) is not off.
                if value >> 8 > 2 {
                    return None;
                }
                value & 0x7f
            }
            _ => value,
        };
        (current <= self.maximum()).then_some(current)
    }

    fn encode(self, target: u32) -> Option<u32> {
        if target > self.maximum() {
            return None;
        }
        Some(match self {
            Self::MiniLed2024 => [2, 0, 1][target as usize],
            Self::Keyboard => 0x80 | target,
            _ => target,
        })
    }
}

// Require the presence bit and no unknown high bits. A missing feature
// must never look like an available, disabled control or a stopped fan.
fn supported(raw: u32) -> Result<Option<u32>, Error> {
    match raw {
        0 | 0xffff_fffe => Ok(None),
        0x0001_0000..=0x0001_ffff => Ok(Some(raw & 0xffff)),
        _ => Err(Error::InvalidReply),
    }
}

fn generation(old: Option<u32>, new: Option<u32>) -> Option<Feature> {
    match (old, new) {
        (Some(0..=1), None) => Some(Feature::MiniLed),
        (None, Some(0..=2)) => Some(Feature::MiniLed2024),
        _ => None,
    }
}

fn rpm(value: u32) -> Option<u32> {
    (value <= 120).then(|| value * 100)
}

fn charger(value: u32) -> Option<u32> {
    // Barrel and USB-C flags only. This value is independent of RSOC.
    (value <= 3).then_some(value)
}

impl Interface {
    pub(super) fn payload(&self, key: u32) -> Result<Option<u32>, Error> {
        supported(self.issue([READ, 8, key, 0])?)
    }

    pub fn cpu_temperature(&self) -> Option<f64> {
        let degrees = self.payload(0x0012_0094).ok()??;
        (1..=125).contains(&degrees).then(|| f64::from(degrees))
    }

    pub fn charge_mode(&self) -> Option<u32> {
        charger(self.payload(0x0012_006c).ok()??)
    }

    pub fn fan_speeds(&self) -> [Option<u32>; 3] {
        [0x0011_0013, 0x0011_0014, 0x0011_0031]
            .map(|endpoint| rpm(self.payload(endpoint).ok()??))
    }

    fn mini_led(&self) -> Option<Feature> {
        generation(
            self.payload(Feature::MiniLed as u32).ok()?,
            self.payload(Feature::MiniLed2024 as u32).ok()?,
        )
    }

    fn inspect(&self, feature: Feature) -> Option<Setting> {
        if feature == Feature::Overdrive && self.payload(0x0005_0020).ok()?? != 1 {
            return None;
        }
        let current = feature.read_value(self.payload(feature as u32).ok()??)?;
        Some(Setting { feature, current })
    }

    pub fn settings(&self, keyboard: bool) -> Vec<Setting> {
        [
            Feature::Overdrive,
            Feature::AutomaticBrightness,
            Feature::Lightbar,
            Feature::BootSound,
            Feature::McuPowersave,
            Feature::LidResume,
        ]
        .into_iter()
        .chain(self.mini_led())
        .chain(keyboard.then_some(Feature::Keyboard))
        .filter_map(|feature| self.inspect(feature))
        .collect()
    }

    pub fn set(&self, setting: Setting, target: u32, started: Instant) -> Result<(), Error> {
        if !self.writable {
            return Err(Error::Denied);
        }
        let feature = setting.feature;
        let command = feature.encode(target).ok_or(Error::Rejected)?;
        if (matches!(feature, Feature::MiniLed | Feature::MiniLed2024)
            && self.mini_led() != Some(feature))
            || self.inspect(feature) != Some(setting)
            || started.elapsed() >= Duration::from_secs(1)
        {
            return Err(Error::Changed);
        }
        if setting.current == target {
            return Ok(());
        }
        // Some panel implementations acknowledge DEVS with zero. Accept
        // only a fresh matching DSTS result after a recognized reply.
        let response = self.issue([SET, 8, feature as u32, command])?;
        if response > 1
            || self.inspect(feature)
                != Some(Setting {
                    feature,
                    current: target,
                })
        {
            return Err(Error::InvalidReply);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_firmware_is_not_a_zero_measurement() {
        assert_eq!(supported(0), Ok(None));
        assert_eq!(supported(0xffff_fffe), Ok(None));
        assert_eq!(supported(0x10000), Ok(Some(0)));
        for value in [1, 0xffff, 0x30000, u32::MAX] {
            assert_eq!(supported(value), Err(Error::InvalidReply));
        }
        assert_eq!(rpm(0), Some(0));
        assert_eq!(rpm(32), Some(3200));
        assert_eq!(rpm(121), None);
    }
    #[test]
    fn mini_led_requires_one_generation_and_reversible_encoding() {
        assert_eq!(generation(Some(0), None), Some(Feature::MiniLed));
        assert_eq!(generation(None, Some(2)), Some(Feature::MiniLed2024));
        assert_eq!(generation(Some(1), Some(1)), None);
        assert_eq!(generation(None, Some(3)), None);
        for (target, raw) in [(0, 2), (1, 0), (2, 1)] {
            assert_eq!(Feature::MiniLed2024.encode(target), Some(raw));
            assert_eq!(Feature::MiniLed2024.read_value(raw), Some(target));
        }
        assert_eq!(Feature::MiniLed.encode(2), None);
        assert_eq!(Feature::Overdrive.read_value(2), None);
    }
    #[test]
    fn keyboard_masks_are_bounded_and_unknown_is_not_off() {
        assert_eq!(Feature::Keyboard.read_value(0x182), Some(2));
        assert_eq!(Feature::Keyboard.encode(3), Some(0x83));
        assert_eq!(Feature::Keyboard.read_value(0x8000), None);
        assert_eq!(Feature::Keyboard.read_value(0x84), None);
        assert_eq!(Feature::Keyboard.encode(4), None);
    }

    #[test]
    fn system_switches_reject_unknown_status_bits_and_non_boolean_writes() {
        for (feature, id) in [
            (Feature::BootSound, 0x130022),
            (Feature::McuPowersave, 0x1200e2),
            (Feature::LidResume, 0x120031),
        ] {
            assert_eq!(feature as u32, id);
            for bit in 0..=1 {
                assert_eq!(feature.read_value(bit), Some(bit));
                assert_eq!(feature.encode(bit), Some(bit));
            }
            assert_eq!(feature.read_value(2), None);
            assert_eq!(feature.encode(2), None);
        }
        for mode in 0..=3 {
            assert_eq!(charger(mode), Some(mode));
        }
        assert_eq!(charger(4), None);
        assert_eq!(charger(80), None);
    }
}
