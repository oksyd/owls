//! Windows user power policies. A scheme and its AC/DC PERFBOOSTMODE are
//! configured separately, and every change requires activation and readback.
use super::graphics::local_console;
use std::ptr;
use windows::{
    Win32::{
        Foundation::{ERROR_NO_MORE_ITEMS, HLOCAL, LocalFree, WIN32_ERROR},
        System::{Power::*, Registry::REG_DWORD, SystemServices::*},
    },
    core::GUID,
};

const SUB: GUID = GUID_PROCESSOR_SETTINGS_SUBGROUP;
const BOOST: GUID = GUID_PROCESSOR_PERF_BOOST_MODE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Denied,
    Changed,
    Rejected,
    Uncertain,
}

fn active() -> Option<GUID> {
    let mut raw = ptr::null_mut();
    // SAFETY: Windows allocates a single GUID. Copy its value before
    // releasing the allocation on the same path.
    unsafe {
        PowerGetActiveScheme(None, &mut raw).ok().ok()?;
        let id = *raw.as_ref()?;
        let _ = LocalFree(Some(HLOCAL(raw.cast())));
        (id != GUID::zeroed()).then_some(id)
    }
}

fn plans() -> Option<Vec<GUID>> {
    let mut result = Vec::new();
    for i in 0..128 {
        let mut id = GUID::zeroed();
        let mut size = size_of::<GUID>() as u32;
        // SAFETY: ACCESS_SCHEME returns one GUID. No machine or registry
        // handles are supplied. Do not publish a partial enumeration.
        let code = unsafe {
            PowerEnumerate(
                None,
                None,
                None,
                ACCESS_SCHEME,
                i,
                Some(ptr::from_mut(&mut id).cast()),
                &mut size,
            )
        };
        if code == ERROR_NO_MORE_ITEMS {
            return Some(result);
        }
        if code.is_err()
            || size as usize != size_of::<GUID>()
            || id == GUID::zeroed()
            || result.contains(&id)
        {
            return None;
        }
        result.push(id);
    }
    None
}

fn index(scheme: GUID, ac: bool) -> Option<u32> {
    let mut value = 0;
    // SAFETY: read the selected plan's own AC or DC value into one DWORD.
    unsafe {
        if ac {
            PowerReadACValueIndex(None, Some(&scheme), Some(&SUB), Some(&BOOST), &mut value)
        } else {
            WIN32_ERROR(PowerReadDCValueIndex(
                None,
                Some(&scheme),
                Some(&SUB),
                Some(&BOOST),
                &mut value,
            ))
        }
    }
    .ok()
    .ok()?;
    (value <= PROCESSOR_PERF_BOOST_MODE_MAX).then_some(value)
}

fn supported(value: u32) -> bool {
    if value > PROCESSOR_PERF_BOOST_MODE_MAX {
        return false;
    }
    let mut number = u32::MAX;
    let mut size = size_of::<u32>() as u32;
    let mut kind = 0;
    // SAFETY: the documented boost enumeration uses DWORD values. Reject
    // unavailable indices, non-DWORD data and unknown platform encodings.
    let result = unsafe {
        PowerReadPossibleValue(
            None,
            Some(&SUB),
            Some(&BOOST),
            Some(&mut kind),
            value,
            Some(ptr::from_mut(&mut number).cast()),
            &mut size,
        )
    };
    result.is_ok() && size == 4 && kind == REG_DWORD.0 && number == value
}

fn permitted(id: GUID, ac: Option<bool>) -> bool {
    // SAFETY: access checks query restrictions on the current user's plan
    // and the exact processor policy that would be written.
    unsafe {
        PowerSettingAccessCheck(ACCESS_ACTIVE_SCHEME, None).is_ok()
            && PowerSettingAccessCheck(ACCESS_SCHEME, Some(&id)).is_ok()
            && ac.is_none_or(|ac| {
                PowerSettingAccessCheck(
                    if ac {
                        ACCESS_AC_POWER_SETTING_INDEX
                    } else {
                        ACCESS_DC_POWER_SETTING_INDEX
                    },
                    Some(&BOOST),
                )
                .is_ok()
            })
    }
}

pub fn name(id: GUID) -> String {
    match id {
        GUID_TYPICAL_POWER_SAVINGS => "balanced".into(),
        GUID_MIN_POWER_SAVINGS => "performance".into(),
        GUID_MAX_POWER_SAVINGS => "low-power".into(),
        _ => format!("scheme-{:032x}", id.to_u128()),
    }
}

pub fn friendly_name(id: GUID) -> Option<String> {
    // The size is in bytes, including the UTF-16 terminator. A missing or
    // oversized name must never remove a plan from the enumeration.
    let mut buffer = [0u16; 512];
    let mut bytes = size_of_val(&buffer) as u32;
    // SAFETY: the GUID and aligned output buffer live for the entire call.
    unsafe {
        PowerReadFriendlyName(
            None,
            Some(&id),
            None,
            None,
            Some(buffer.as_mut_ptr().cast()),
            &mut bytes,
        )
    }
    .ok()
    .ok()?;
    if !bytes.is_multiple_of(2) {
        return None;
    }
    let units = buffer.get(..bytes as usize / 2)?;
    let text = String::from_utf16(units.strip_suffix(&[0])?).ok()?;
    let text = text.trim();
    (!text.is_empty() && !text.contains(char::is_control)).then(|| text.to_owned())
}

pub struct Policy {
    pub active: GUID,
    pub schemes: Vec<GUID>,
    pub boost: Option<u32>,
    pub ac: Option<bool>,
}

pub fn read(ac: Option<bool>) -> Option<Policy> {
    let selected = active()?;
    let schemes = plans()
        .filter(|ids| ids.contains(&selected))
        .unwrap_or_else(|| vec![selected]);
    let boost = ac.and_then(|source| index(selected, source));
    (active() == Some(selected)).then_some(Policy {
        active: selected,
        schemes,
        boost,
        ac,
    })
}

fn activate(id: GUID) -> bool {
    // SAFETY: callers resolve this ID from an enumerated plan and check
    // access, session, and current state before activation.
    unsafe { PowerSetActiveScheme(None, Some(&id)).is_ok() }
}

fn set(id: GUID, ac: bool, value: u32) -> bool {
    // SAFETY: only the validated boost mode index of the pinned AC/DC
    // policy is written. Windows requires reactivation for it to apply.
    unsafe {
        if ac {
            PowerWriteACValueIndex(None, &id, Some(&SUB), Some(&BOOST), value)
        } else {
            WIN32_ERROR(PowerWriteDCValueIndex(
                None,
                &id,
                Some(&SUB),
                Some(&BOOST),
                value,
            ))
        }
    }
    .is_ok()
}

impl Policy {
    pub fn allowed(&self) -> bool {
        self.schemes.len() > 1 && self.schemes.iter().all(|&id| permitted(id, None))
    }

    pub fn adjustable(&self, enabled: u32) -> bool {
        self.boost.is_some_and(supported)
            && self.ac.is_some()
            && enabled != 0
            && supported(0)
            && supported(enabled)
            && permitted(self.active, self.ac)
    }

    pub fn select(&self, target: &str) -> Result<(), Error> {
        let next = self
            .schemes
            .iter()
            .copied()
            .find(|&id| name(id) == target)
            .ok_or(Error::Changed)?;
        if !local_console() || !permitted(next, None) {
            return Err(Error::Denied);
        }
        if plans().as_ref() != Some(&self.schemes) || active() != Some(self.active) {
            return Err(Error::Changed);
        }
        if !activate(next) {
            return Err(Error::Rejected);
        }
        if active() != Some(next) {
            return Err(Error::Uncertain);
        }
        Ok(())
    }

    pub fn change(&self, enabled: u32, on: bool) -> Result<(), Error> {
        let ac = self.ac.ok_or(Error::Changed)?;
        let previous = self.boost.ok_or(Error::Changed)?;
        let id = self.active;
        if !local_console() || !self.adjustable(enabled) {
            return Err(Error::Denied);
        }
        if active() != Some(id) || index(id, ac) != self.boost || super::power().ac != self.ac {
            return Err(Error::Changed);
        }
        let target = if on { enabled } else { 0 };
        if !set(id, ac, target) {
            return Err(Error::Rejected);
        }
        if active() == Some(id)
            && super::power().ac == self.ac
            && activate(id)
            && active() == Some(id)
            && index(id, ac) == Some(target)
        {
            return Ok(());
        }
        // Restore exactly the pre-write DWORD, only when it is still our
        // value. Never activate another user's newly selected power plan.
        if local_console()
            && active() == Some(id)
            && index(id, ac) == Some(target)
            && set(id, ac, previous)
            && active() == Some(id)
            && activate(id)
            && index(id, ac) == Some(previous)
        {
            return Err(Error::Rejected);
        }
        Err(Error::Uncertain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguish_custom_schemes_and_use_stable_names() {
        assert_eq!(name(GUID_TYPICAL_POWER_SAVINGS), "balanced");
        assert_eq!(name(GUID_MIN_POWER_SAVINGS), "performance");
        assert_eq!(name(GUID_MAX_POWER_SAVINGS), "low-power");
        assert_ne!(name(GUID::from_u128(77)), name(GUID::from_u128(88)));
    }
}
