//! ThinkPad WMI BIOS interface. The firmware dictionary and method contracts:
//! https://docs.lenovocdrt.com/ref/bios/wmi/wmi_guide/
//! https://docs.lenovocdrt.com/ref/bios/settings/thinkpad/keyboardmouse/
pub mod charge;

use super::wmi;

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{E_ACCESSDENIED, GENERIC_READ, GENERIC_WRITE, HANDLE},
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::Wmi::*,
    },
    core::{Owned, w},
};
use wmi::Session;

pub(super) fn pm_device(write: bool) -> windows::core::Result<Owned<HANDLE>> {
    let access = if write {
        GENERIC_READ | GENERIC_WRITE
    } else {
        GENERIC_READ
    };
    // SAFETY: fixed PnP driver path and synchronous I/O. Never install,
    // start, stop or reconfigure the kernel driver.
    unsafe {
        let raw = CreateFileW(
            w!(r"\\.\IBMPMDRV"),
            access.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )?;
        Ok(Owned::new(raw))
    }
}

fn failure(e: windows::core::Error) -> Error {
    let code = e.code();
    if code == E_ACCESSDENIED || code.0 == WBEM_E_ACCESS_DENIED.0 {
        Error::Denied
    } else if code.0 == WBEM_E_INVALID_CLASS.0 || code.0 == WBEM_E_INVALID_NAMESPACE.0 {
        Error::Unsupported
    } else {
        Error::Unavailable
    }
}

type Map = BTreeMap<String, String>;

#[derive(Default)]
pub struct Bios {
    pub current: Map,
    pub choices: BTreeMap<String, Vec<String>>,
    pub unlocked: bool,
    pub methods: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Unsupported,
    Denied,
    Unavailable,
    Changed,
    Busy,
    Rejected,
    Uncertain,
}

// Never return arbitrary BIOS values, serial numbers or credentials. These
// names and enum spellings are case sensitive on ThinkPad firmware.
fn supported(key: &str, value: &str) -> bool {
    match key {
        "TrackPoint" | "TouchPad" => matches!(value, "Enable" | "Disable" | "Automatic"),
        "KeyboardBeep"
        | "StartupOptionKeys"
        | "FnCtrlKeySwap"
        | "FnSticky"
        | "FnKeyAsPrimary"
        | "IntelligentCoolingBoost"
        | "OnByAcAttach"
        | "ePrivacyLock"
        | "AlwaysOnUSB"
        | "ChargeInBatteryMode"
        | "WakeOnLANDock" => matches!(value, "Enable" | "Disable"),
        "WakeOnLAN" => matches!(value, "ACOnly" | "Disable" | "ACandBattery"),
        "AdaptiveThermalManagementAC" | "AdaptiveThermalManagementBattery" => {
            matches!(value, "Balanced" | "MaximizePerformance")
        }
        "CPUPowerManagement" => matches!(value, "Disable" | "Automatic"),
        "GraphicsDevice" => matches!(value, "SwitchableGfx" | "DiscreteGfx"),
        "BootDisplayDevice" => matches!(value, "LCD" | "ExternalDisplay"),
        "TotalGraphicsMemory" => matches!(value, "256MB" | "512MB"),
        "UMAFramebufferSize" => matches!(value, "Auto" | "1GB" | "2GB" | "4GB" | "8GB"),
        _ => false,
    }
}

fn setting(input: &str) -> Option<(&str, &str)> {
    let (key, value) = input.split_once(',')?;
    supported(key, value).then_some((key, value))
}

fn selectable(key: &str) -> bool {
    matches!(
        key,
        "TrackPoint"
            | "TouchPad"
            | "KeyboardBeep"
            | "StartupOptionKeys"
            | "CPUPowerManagement"
            | "FnCtrlKeySwap"
            | "FnSticky"
            | "FnKeyAsPrimary"
            | "AdaptiveThermalManagementAC"
            | "AdaptiveThermalManagementBattery"
            | "OnByAcAttach"
            | "AlwaysOnUSB"
            | "ChargeInBatteryMode"
            | "WakeOnLAN"
            | "WakeOnLANDock"
            | "GraphicsDevice"
    )
}

fn current(session: &Session) -> Result<Map, Error> {
    let mut values = Map::new();
    for row in session
        .query("SELECT CurrentSetting FROM Lenovo_BiosSetting")
        .map_err(failure)?
    {
        let Ok(line) = row.text(w!("CurrentSetting")) else {
            continue;
        };
        if let Some((key, value)) = setting(&line)
            && values.insert(key.into(), value.into()).is_some()
        {
            return Err(Error::Changed);
        }
    }
    Ok(values)
}

fn selections(key: &str, current: &str, input: &str) -> Option<Vec<String>> {
    let values: Vec<_> = input.split(',').map(str::trim).map(str::to_owned).collect();
    (selectable(key)
        && (2..=3).contains(&values.len())
        && values.iter().any(|v| v == current)
        && values
            .iter()
            .enumerate()
            .all(|(i, v)| supported(key, v) && !values[..i].contains(v)))
    .then_some(values)
}

fn unlocked(session: &Session) -> bool {
    // Any password, certificate policy or unknown mask blocks all writes.
    session
        .one("SELECT PasswordState FROM Lenovo_BiosPasswordSettings")
        .and_then(|r| r.number(w!("PasswordState")))
        .ok()
        == Some(0)
}

fn options(get: &wmi::Method<'_>, key: &str, value: &str) -> Option<Vec<String>> {
    let input = get.prepare(Some((w!("Item"), key))).ok()?;
    let raw = get.call(input).ok()?.text(w!("Selections")).ok()?;
    selections(key, value, &raw)
}

pub fn read(check_controls: bool) -> Result<Bios, Error> {
    let session = Session::open().map_err(failure)?;
    let mut bios = Bios {
        current: current(&session)?,
        ..Default::default()
    };
    if !check_controls {
        return Ok(bios);
    }
    bios.unlocked = unlocked(&session);
    let Ok(get) = session.method("GetBiosSelections") else {
        return Ok(bios);
    };
    bios.methods = bios.unlocked
        && session.method("SetBiosSetting").is_ok()
        && session.method("SaveBiosSettings").is_ok();
    for (key, value) in &bios.current {
        // Keep physical display modes observable for post-boot verification.
        if (bios.methods || key == "GraphicsDevice")
            && selectable(key)
            && let Some(entries) = options(&get, key, value)
        {
            bios.choices.insert(key.clone(), entries);
        }
    }
    Ok(bios)
}

fn reply(value: &str) -> Result<(), Error> {
    match value {
        "Success" => Ok(()),
        "Access Denied" => Err(Error::Denied),
        "System Busy" => Err(Error::Busy),
        "Invalid Parameter" | "Not Supported" | "Item is show only, inaccessible" => {
            Err(Error::Rejected)
        }
        _ => Err(Error::Uncertain),
    }
}

pub fn safe_target(current: &Map, key: &str, target: &str) -> bool {
    if !selectable(key) || !supported(key, target) {
        return false;
    }
    let get = |k: &str| current.get(k).map(String::as_str);
    match (key, target) {
        ("TrackPoint", "Disable") => matches!(get("TouchPad"), Some("Enable" | "Automatic")),
        ("TouchPad", "Disable") => matches!(get("TrackPoint"), Some("Enable" | "Automatic")),
        ("GraphicsDevice", _) => get("BootDisplayDevice") == Some("LCD"),
        ("ChargeInBatteryMode", _) => get("AlwaysOnUSB") == Some("Enable"),
        _ => true,
    }
}

/// Prepare both method calls before staging any change. Lenovo's Save is
/// system-wide. Never call Discard, which can erase another tool's work.
pub fn apply(
    expected: &Map,
    key: &str,
    target: &str,
    preview: bool,
    started: Instant,
    guard: impl FnOnce() -> bool,
) -> Result<(), Error> {
    let before = expected.get(key).ok_or(Error::Unsupported)?;
    if before == target || !safe_target(expected, key, target) {
        return Err(Error::Changed);
    }
    let session = Session::open().map_err(failure)?;
    if !unlocked(&session) {
        return Err(Error::Denied);
    }
    let get = session.method("GetBiosSelections").map_err(failure)?;
    if !options(&get, key, before).is_some_and(|v| v.iter().any(|s| s == target)) {
        return Err(Error::Changed);
    }
    let set = session.method("SetBiosSetting").map_err(failure)?;
    let save = session.method("SaveBiosSettings").map_err(failure)?;
    let input = set
        .prepare(Some((w!("parameter"), &format!("{key},{target}"))))
        .map_err(failure)?;
    let commit = save.prepare(None).map_err(failure)?;
    if current(&session)? != *expected
        || !guard()
        || super::power().ac != Some(true)
        || started.elapsed() >= Duration::from_secs(1)
    {
        return Err(Error::Changed);
    }
    if preview {
        return Ok(());
    }
    let result = set
        .call(input)
        .and_then(|r| r.text(w!("return")))
        .map_err(|_| Error::Uncertain)?;
    reply(&result)?;
    let saved = save
        .call(commit)
        .and_then(|r| r.text(w!("return")))
        .map_err(|_| Error::Uncertain)?;
    // Any error after staging leaves the machine in an uncertain state.
    reply(&saved).map_err(|_| Error::Uncertain)?;
    let after = current(&session).map_err(|_| Error::Uncertain)?;
    readback(expected, key, target, after)
}

fn readback(expected: &Map, key: &str, target: &str, after: Map) -> Result<(), Error> {
    let mut intended = expected.clone();
    intended.insert(key.to_owned(), target.to_owned());
    // Some versions report active values until the next boot. The engine
    // retains its reboot journal until it observes the actual target.
    if after != *expected && after != intended {
        return Err(Error::Uncertain);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accept_only_known_values_and_real_selections() {
        assert!(setting("FnCtrlKeySwap,Enable").is_some());
        assert!(setting("TrackPoint,Automatic").is_some());
        for key in ["KeyboardBeep", "StartupOptionKeys"] {
            assert!(selections(key, "Enable", "Disable,Enable").is_some());
            assert!(selections(key, "Enable", "Automatic,Enable").is_none());
        }
        assert!(selections("CPUPowerManagement", "Automatic", "Automatic,Disable").is_some());
        assert!(selections("CPUPowerManagement", "Automatic", "Automatic,Enable").is_none());
        for bad in [
            "SupervisorPassword,x",
            "AssetTag,private",
            "FnSticky,Enable\n",
            "TouchPad,Enable,extra",
        ] {
            assert!(setting(bad).is_none());
        }
        assert!(selections("TrackPoint", "Automatic", "Automatic,Disable").is_some());
        for raw in [
            "Enable,Disable",
            "Automatic",
            "Automatic,Automatic",
            "Automatic,Unknown",
        ] {
            assert!(selections("TrackPoint", "Automatic", raw).is_none());
        }
        for key in [
            "ePrivacyLock",
            "IntelligentCoolingBoost",
            "BootDisplayDevice",
        ] {
            assert!(!selectable(key));
        }
    }
    #[test]
    fn do_not_disable_the_last_pointer_or_switch_an_external_output() {
        let mut items = Map::new();
        assert!(!safe_target(&items, "TrackPoint", "Disable"));
        items.insert("TouchPad".into(), "Disable".into());
        assert!(!safe_target(&items, "TrackPoint", "Disable"));
        items.insert("TouchPad".into(), "Automatic".into());
        assert!(safe_target(&items, "TrackPoint", "Disable"));
        assert!(!safe_target(&items, "GraphicsDevice", "DiscreteGfx"));
        items.insert("BootDisplayDevice".into(), "LCD".into());
        assert!(safe_target(&items, "GraphicsDevice", "DiscreteGfx"));
        assert!(!safe_target(&items, "GraphicsDevice", "Eco"));
    }
    #[test]
    fn reject_partial_or_conflicting_readback() {
        let baseline = Map::from([
            ("TouchPad".into(), "Enable".into()),
            ("TrackPoint".into(), "Enable".into()),
        ]);
        let mut after = baseline.clone();
        let check = |values| readback(&baseline, "TouchPad", "Disable", values);
        assert!(check(after.clone()).is_ok());
        after.insert("TouchPad".into(), "Disable".into());
        assert!(check(after.clone()).is_ok());
        after.insert("TrackPoint".into(), "Disable".into());
        assert_eq!(check(after), Err(Error::Uncertain));
        assert_eq!(check(Map::new()), Err(Error::Uncertain));
    }

    #[test]
    fn exact_success_required() {
        assert_eq!(reply("Success"), Ok(()));
        assert_eq!(reply("System Busy"), Err(Error::Busy));
        assert_eq!(reply("Access Denied"), Err(Error::Denied));
        assert_eq!(reply("success"), Err(Error::Uncertain));
    }
}
