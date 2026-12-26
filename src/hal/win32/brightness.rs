//! Query the WMI core monitor provider. Its levels are discrete percentages.
//! https://learn.microsoft.com/windows/win32/wmicoreprov/wmimonitorbrightness
use super::{display, graphics, wmi::Session};
use windows::{Win32::Foundation::LUID, core::w};

#[derive(Clone, PartialEq)]
pub struct Backlight {
    instance: String,
    owner: LUID,
    pub current: u8,
    pub levels: Vec<u8>,
    pub controllable: bool,
}

fn choices(mut levels: Vec<u8>, current: u8) -> Option<Vec<u8>> {
    if !levels.contains(&current) || levels.iter().any(|v| *v > 100) {
        return None;
    }
    levels.sort_unstable();
    levels.dedup();
    levels.retain(|v| *v > 0);
    (!levels.is_empty()).then_some(levels)
}

impl Backlight {
    #[cfg(test)]
    pub(crate) fn fixture(current: u8) -> Self {
        Self {
            instance: "DISPLAY\\TEST".into(),
            owner: LUID::default(),
            current,
            levels: vec![25, 50, 75, 100],
            controllable: true,
        }
    }

    pub fn read() -> Option<Self> {
        if !graphics::local_console() {
            return None;
        }
        Self::sample(&Session::open().ok()?)
    }
    fn sample(session: &Session) -> Option<Self> {
        let owner = display::panel_owner()?;
        let row = session
            .one("SELECT * FROM WmiMonitorBrightness WHERE Active=TRUE")
            .ok()?;
        let current = u8::try_from(row.number(w!("CurrentBrightness")).ok()?).ok()?;
        let levels = row.levels().ok()?;
        if row.number(w!("Levels")).ok()? as usize != levels.len() {
            return None;
        }
        let instance = row.text(w!("InstanceName")).ok()?;
        if !instance.starts_with("DISPLAY\\") || instance.contains(char::is_control) {
            return None;
        }
        let controllable = session.brightness_method(&instance).is_ok();
        Some(Self {
            instance,
            owner,
            current,
            levels: choices(levels, current)?,
            controllable,
        })
    }

    pub fn set(&self, target: u8) -> Result<Self, u8> {
        if !self.controllable || !self.levels.contains(&target) {
            return Err(2);
        }
        let session = Session::open().map_err(|_| 4)?;
        let method = session.brightness_method(&self.instance).map_err(|_| 6)?;
        if !graphics::local_console() || Self::sample(&session).as_ref() != Some(self) {
            return Err(6);
        }
        method.set_brightness(target).map_err(|_| 12)?;
        for _ in 0..5 {
            let next = Self::sample(&session).ok_or(12)?;
            if next.instance != self.instance
                || next.owner != self.owner
                || next.levels != self.levels
            {
                return Err(12);
            }
            if next.current == target {
                return Ok(next);
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        Err(12)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_advertised_nonzero_brightness_levels() {
        assert_eq!(choices(vec![0, 50, 10, 50], 10), Some(vec![10, 50]));
        assert!(choices(vec![20, 100], 10).is_none());
        assert!(choices(vec![0, 100, 101], 100).is_none());
    }
}
