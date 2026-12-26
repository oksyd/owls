//! Convert untrusted requests into unambiguous operations against a fresh registry.
use crate::core::{Action, Capability, Change, Failure, Request, Response, Snapshot, Status};
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct Operation {
    pub capability: Capability,
    pub desired: Value,
}

pub fn native_graphics(cap: &Capability) -> bool {
    cap.kind == "gpu_switch"
        && cap.device == "system"
        && (thinkpad_graphics(cap)
            || (cap.id == "asus.gpu.mode"
                && matches!(
                    cap.controller.as_str(),
                    "asus-armoury" | "asus-nb-wmi" | "asus-sci"
                )))
}

pub fn rog_graphics(cap: &Capability) -> bool {
    native_graphics(cap)
        && cap.controller == "asus-sci"
        && matches!(cap.source.as_str(), "ATKACPI" | "AsusAtkWmi_WMNB")
}

pub fn desktop_rog(state: &Snapshot) -> bool {
    !state.simulated
        && state.capabilities.iter().any(|cap| {
            rog_graphics(cap)
                && cap.writable
                && cap.readable
                && cap.verified
                && cap.status == Status::Available
        })
}

pub fn thinkpad_graphics(cap: &Capability) -> bool {
    cap.kind == "gpu_switch"
        && cap.device == "system"
        && matches!(
            (
                cap.id.as_str(),
                cap.controller.as_str(),
                cap.source.as_str()
            ),
            ("think-lmi.gpu.mode", "think-lmi", "firmware-attributes")
                | (
                    "lenovo-wmi.gpu.mode",
                    "Lenovo BIOS WMI",
                    "Lenovo_BiosSetting"
                )
        )
}

/// Route the confirmed operation through the firmware permission. The daemon
/// independently rejects a normal Set or profile targeting this controller.
pub fn firmware_graphics_request(request: &mut Request, response: &Response) -> bool {
    if let Action::Set { change } = &request.action
        && change.kind == "gpu_switch"
        && response
            .snapshot
            .as_ref()
            .is_some_and(|s| !s.simulated && s.capabilities.iter().any(thinkpad_graphics))
    {
        request.action = Action::FirmwareGraphics {
            change: change.clone(),
        };
        return true;
    }
    false
}

fn allowed_firmware(cap: &Capability, value: &Value) -> bool {
    let windows = cap.controller == "Lenovo BIOS WMI" && cap.source == "Lenovo_BiosSetting";
    let linux = cap.controller == "think-lmi" && cap.source == "firmware-attributes";
    if !cap.reboot || !(windows || linux) {
        return false;
    }
    let Some(value) = value.as_str() else {
        return false;
    };
    firmware_value(&cap.controller, &cap.device, value)
}

pub(crate) fn firmware_value(controller: &str, key: &str, value: &str) -> bool {
    let windows = controller == "Lenovo BIOS WMI";
    let linux = controller == "think-lmi";
    if !(windows || linux) {
        return false;
    }
    match key {
        "KeyboardBeep"
        | "StartupOptionKeys"
        | "FnCtrlKeySwap"
        | "FnSticky"
        | "FnKeyAsPrimary"
        | "AlwaysOnUSB"
        | "ChargeInBatteryMode"
        | "WakeOnLANDock" => matches!(value, "Enable" | "Disable"),
        "FnLock" | "FnKeyLock" if linux => matches!(value, "Enable" | "Disable"),
        "WakeOnLAN" => matches!(value, "Disable" | "ACOnly" | "ACandBattery"),
        "OnByAcAttach" => matches!(value, "Enable" | "Disable"),
        "CPUPowerManagement" => matches!(value, "Automatic" | "Disable"),
        "TrackPoint" | "TouchPad" => matches!(value, "Automatic" | "Enable" | "Disable"),
        "AdaptiveThermalManagementAC" | "AdaptiveThermalManagementBattery" => {
            matches!(value, "Balanced" | "MaximizePerformance")
        }
        _ => false,
    }
}

pub fn supports_auto(cap: &Capability) -> bool {
    ["hybrid", "eco"]
        .iter()
        .all(|mode| cap.choices.iter().any(|v| v == mode))
}

/// Optimized is an Owls policy. Never send "auto" to a hardware interface.
pub fn graphics_target(power: Option<bool>, desired: &Value) -> Result<Value, Failure> {
    if desired != "auto" {
        return Ok(desired.clone());
    }
    match power {
        Some(true) => Ok(json!("hybrid")),
        Some(false) => Ok(json!("eco")),
        None => Err(Failure::new(6, "Cannot verify the current power source")),
    }
}

pub fn mux_change(current: &Value, target: &Value) -> bool {
    (current == "discrete") != (target == "discrete")
}

/// Both frontends confirm exactly the reviewed physical transition, including
/// the AC-dependent target of an Optimized request and the reboot boundary.
pub fn valid_gpu_preview(request: &Request, response: &Response) -> bool {
    let (Action::Set { change }, Some(state), Some([row])) = (
        &request.action,
        response.snapshot.as_ref(),
        response.data.as_array().map(Vec::as_slice),
    ) else {
        return false;
    };
    if !response.success || change.kind != "gpu_switch" {
        return false;
    }
    let Ok(op) = prepare(state, change) else {
        return false;
    };
    if state.service == "local"
        && !(rog_graphics(&op.capability) && desktop_rog(state)
            || state.desktop_controls
                && !state.simulated
                && thinkpad_graphics(&op.capability)
                && op.capability.controller == "Lenovo BIOS WMI")
    {
        return false;
    }
    let Ok(target) = graphics_target(state.ac_connected, &change.value) else {
        return false;
    };
    let policy = state
        .capabilities
        .iter()
        .find(|c| c.kind == "gpu_policy")
        .and_then(|c| c.current.as_str())
        .unwrap_or("manual");
    let previous = &op.capability.current;
    row["kind"] == "gpu_switch"
        && row["status"] == "preview"
        && row["previous"] == *previous
        && row["desired"] == change.value
        && row["device"] == op.capability.device
        && row["policy"] == policy
        && row["target"] == target
        && row["reboot"] == (!state.simulated && mux_change(previous, &target))
}

pub fn desktop_refresh(cap: &Capability) -> bool {
    cap.kind == "display_refresh_rate"
        && cap.device == "internal"
        && matches!(
            (cap.controller.as_str(), cap.source.as_str()),
            ("Windows", "ChangeDisplaySettingsExW") | ("GNOME", "org.gnome.Mutter.DisplayConfig")
        )
}

/// Only confirm the display and rate present in this session's preview.
pub fn valid_refresh_preview(request: &Request, response: &Response) -> bool {
    let (Action::Set { change }, Some(state), Some([row])) = (
        &request.action,
        response.snapshot.as_ref(),
        response.data.as_array().map(Vec::as_slice),
    ) else {
        return false;
    };
    let Ok(op) = prepare(state, change) else {
        return false;
    };
    response.success
        && !state.simulated
        && desktop_refresh(&op.capability)
        && row["kind"] == change.kind
        && row["status"] == "preview"
        && row["device"] == op.capability.device
        && row["previous"] == op.capability.current
        && row["actual"] == op.capability.current
        && row["confirmation"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
        && row["desired"] == change.value
}

pub fn strix_header(cap: &Capability) -> bool {
    cap.source == "nct6775"
        && cap.controller == "NCT6798"
        && cap.id == format!("asus.strix.{}.{}", cap.device, cap.kind)
        && match cap.kind.as_str() {
            "fan_curve" => matches!(
                cap.device.as_str(),
                "cpu-fan"
                    | "chassis-fan-1"
                    | "chassis-fan-2"
                    | "chassis-fan-3"
                    | "chassis-fan-4"
                    | "chassis-fan-5"
            ),
            "pump_mode" => cap.device == "aio-pump",
            _ => false,
        }
}

pub fn aura(cap: &Capability) -> bool {
    cap.device == "motherboard"
        && cap.controller == "OpenRGB"
        && cap.source == "OpenRGB SDK"
        && matches!(cap.kind.as_str(), "rgb_color" | "rgb_effect")
}

fn invalid() -> Failure {
    Failure::new(2, "Value outside supported range or choices")
}

fn power_channel(cap: &Capability) -> bool {
    cap.id == format!("asus.{}", cap.device)
        && matches!(
            (cap.kind.as_str(), cap.device.as_str()),
            (
                "cpu_power_limit",
                "ppt_pl1_spl"
                    | "ppt_pl2_sppt"
                    | "ppt_pl3_fppt"
                    | "ppt_apu_sppt"
                    | "ppt_platform_sppt"
            ) | ("gpu_power_limit", "nv_dynamic_boost" | "nv_tgp")
                | ("gpu_temperature_target", "nv_temp_target")
        )
}

/// A few documented ASUS commands have no matching getter. Never use a
/// failed read of a normally readable control as a write-only fallback.
pub fn asus_command(cap: &Capability) -> bool {
    if cap.persistence != "command" || cap.readable || !cap.current.is_null() || cap.restorable {
        return false;
    }
    if cap.controller != "asus-sci" {
        return cap.controller == "asus-nb-wmi"
            && cap.source == "sysfs"
            && cap.id == "asus.rgb_color"
            && cap.kind == "rgb_color"
            && cap.device == "keyboard";
    }
    if power_channel(cap) {
        return cap.source == "ATKACPI";
    }
    cap.id == format!("asus.{}", cap.kind)
        && match (cap.source.as_str(), cap.kind.as_str()) {
            ("ATKACPI", "battery_charge_limit") => !cap.device.is_empty(),
            ("ATKACPI", "thermal_profile") => cap.device == "system",
            ("HID", "keyboard_backlight" | "rgb_color") => cap.device == "keyboard",
            _ => false,
        }
}

pub fn manual_only(op: &Operation) -> bool {
    asus_command(&op.capability)
        || power_channel(&op.capability)
        || (op.capability.kind == "fan_mode" && op.desired == "custom")
}

fn integer(cap: &Capability, value: &Value) -> Result<i64, Failure> {
    let number = value.as_i64().ok_or_else(invalid)?;
    let (Some(min), Some(max), Some(step)) = (cap.min, cap.max, cap.step) else {
        return Err(Failure::new(12, "Missing hardware limits"));
    };
    if step <= 0 || !(min..=max).contains(&number) || number.abs_diff(min) % step as u64 != 0 {
        return Err(invalid());
    }
    Ok(number)
}

pub fn prepare(state: &Snapshot, change: &Change) -> Result<Operation, Failure> {
    let (capability, desired) = validate(state, change)?;
    Ok(Operation {
        capability: capability.clone(),
        desired,
    })
}

/// Check an offered value without copying the entire device and its list of
/// supported levels. Only prepared operations need their own capability.
pub(crate) fn validate<'a>(
    state: &'a Snapshot,
    change: &Change,
) -> Result<(&'a Capability, Value), Failure> {
    let mut candidates = state.capabilities.iter().filter(|cap| {
        cap.kind == change.kind && change.device.as_ref().is_none_or(|id| &cap.device == id)
    });
    let cap = candidates
        .next()
        .ok_or_else(|| Failure::new(3, "Device or capability not supported"))?;
    if candidates.next().is_some() {
        return Err(Failure::new(2, "Ambiguous target. Specify --device"));
    }
    let command = asus_command(cap) && !state.simulated;
    match cap.status {
        Status::Blocked | Status::Conflict
            if (cap.kind == "gpu_switch" || strix_header(cap)) && !cap.condition.is_empty() =>
        {
            return Err(Failure::new(6, cap.condition.clone()));
        }
        Status::PermissionDenied => return Err(Failure::new(4, "Hardware access denied")),
        Status::Conflict => return Err(Failure::new(6, "Another controller owns this channel")),
        Status::Unverified => return Err(Failure::new(12, "Channel has not been verified")),
        Status::Available
            if cap.writable && (cap.readable || command) && cap.verified && !cap.id.is_empty() => {}
        _ => {
            return Err(Failure::new(
                3,
                "Hardware control is disabled or unavailable",
            ));
        }
    }
    if (cap.current.is_null() || cap.persistence == "command") && !command {
        return Err(Failure::new(12, "Current setting is unknown"));
    }
    let mut v = change.value.clone();
    if cap.kind == "cpu_boost" && v == "default" {
        if !cap.default.is_boolean() {
            return Err(Failure::new(
                3,
                "Driver does not provide a CPU boost default",
            ));
        }
        v = cap.default.clone();
    }
    match cap.kind.as_str() {
        "cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target" => {
            if !power_channel(cap)
                || state.ac_connected.is_none()
                || if command {
                    state.ac_connected != Some(true)
                } else {
                    cap.controller != "asus-armoury" || cap.source != "sysfs"
                }
            {
                return Err(invalid());
            }
            if v == "default" {
                v = cap.default.clone();
            }
            integer(cap, &v)?;
        }
        "thermal_profile" => {
            if !command
                || !matches!(v.as_str(), Some("silent" | "balanced" | "turbo"))
                || !cap.choices.iter().any(|mode| v == *mode)
                || (v == "turbo" && state.ac_connected != Some(true))
            {
                return Err(invalid());
            }
        }
        "keyboard_backlight" => {
            if v == "on" {
                v = json!(cap.max);
            }
            let level = integer(cap, &v)?;
            if command && !(0..=3).contains(&level) {
                return Err(invalid());
            }
        }
        "battery_charge_limit" | "battery_charge_threshold" => {
            let battery = state
                .batteries
                .iter()
                .find(|b| b.id == cap.device)
                .ok_or_else(|| Failure::new(12, "Battery identity unavailable"))?;
            let (start, end) = if cap.kind == "battery_charge_threshold" {
                let pair = v.as_array().filter(|a| a.len() == 2).ok_or_else(invalid)?;
                (Some(integer(cap, &pair[0])?), integer(cap, &pair[1])?)
            } else {
                (battery.start.map(i64::from), integer(cap, &v)?)
            };
            if command && (state.batteries.len() != 1 || !matches!(end, 60 | 80 | 100)) {
                return Err(invalid());
            }
            if !(1..=100).contains(&end) || start.is_some_and(|s| s < 0 || s >= end) {
                return Err(invalid());
            }
            if !state.simulated
                && cap.controller == "thinkpad_acpi"
                && state.batteries.iter().any(|other| {
                    other.id != battery.id
                        && other.start.map(i64::from) == start
                        && other.end.map(i64::from) == Some(end)
                })
            {
                return Err(Failure::new(
                    6,
                    "Cannot verify independent battery addressing with identical thresholds",
                ));
            }
            if state
                .capabilities
                .iter()
                .any(|c| c.device == cap.device && c.kind == "battery_full" && c.current == true)
            {
                return Err(Failure::new(6, "Restore temporary full charge first"));
            }
        }
        "display_brightness" => {
            if !v.as_u64().is_some_and(|p| (1..=100).contains(&p))
                || cap.device != "internal"
                || (!state.simulated
                    && cap.source != "backlight"
                    && !(cap.controller == "Windows" && cap.source == "WmiMonitorBrightness"))
                || !cap.choices.contains(&v.to_string())
            {
                return Err(invalid());
            }
        }
        "boot_sound" | "mcu_powersave" | "lid_resume" => {
            if !v.is_boolean()
                || cap.device != "system"
                || (!state.simulated
                    && (!matches!(
                        (cap.controller.as_str(), cap.source.as_str()),
                        ("asus-armoury" | "asus-nb-wmi", "sysfs") | ("asus-sci", "ATKACPI")
                    ) || cap.id != format!("asus.{}", cap.kind)))
            {
                return Err(invalid());
            }
        }
        "display_refresh_rate" | "display_mini_led" => {
            if cap.kind == "display_refresh_rate" && !state.simulated && !desktop_refresh(cap) {
                return Err(invalid());
            }
            if !v.is_u64() || !cap.choices.contains(&v.to_string()) {
                return Err(invalid());
            }
        }
        "trackpoint_sensitivity" | "trackpoint_speed" => {
            integer(cap, &v)?;
        }
        "battery_pause" | "battery_full" => {
            if !v.is_boolean() {
                return Err(invalid());
            }
            if !state.simulated {
                let thinkpad = cap.controller == "thinkpad_acpi"
                    && matches!(cap.device.as_str(), "BAT0" | "BAT1")
                    && matches!(
                        (cap.kind.as_str(), cap.source.as_str()),
                        ("battery_pause", "power_supply") | ("battery_full", "service")
                    );
                let rog = cap.controller == "asus-wmi"
                    && cap.kind == "battery_full"
                    && cap.source == "service"
                    && matches!(cap.device.as_str(), "BAT0" | "BAT1" | "BATC" | "BATT");
                let lenovo = cap.controller == "Lenovo PM Device"
                    && cap.device == "BAT0"
                    && cap.kind == "battery_full"
                    && cap.source == "service";
                if !(thinkpad || rog || lenovo) {
                    return Err(Failure::new(3, "Unsupported battery control"));
                }
                if v == true && state.ac_connected != Some(true) {
                    return Err(Failure::new(
                        6,
                        "Connect AC power before changing charge behavior",
                    ));
                }
            }
            let other = if cap.kind == "battery_full" {
                "battery_pause"
            } else {
                "battery_full"
            };
            if v == true
                && state.capabilities.iter().any(|c| {
                    c.device == cap.device
                        && c.kind == other
                        && (c.current != false || c.status == Status::Conflict)
                })
            {
                return Err(Failure::new(
                    6,
                    "Resume normal charging and restore temporary thresholds first",
                ));
            }
        }
        "pump_mode" | "fan_curve" if !state.simulated || strix_header(cap) => {
            if !super::strix(state) || !strix_header(cap) || change.device.is_none() {
                return Err(Failure::new(
                    3,
                    "Select a verified STRIX header using --device",
                ));
            }
            if !cap.choices.iter().any(|choice| v == *choice)
                || (cap.kind == "pump_mode" && !matches!(v.as_str(), Some("auto" | "boost")))
                || (cap.current == "auto") == (v == "auto")
            {
                return Err(invalid());
            }
        }
        "fan_mode" => {
            let manual =
                cap.controller == "thinkpad_acpi" && cap.current == "manual" && v == "auto";
            let custom = cap.controller == "asus_custom_fan_curve"
                && ((cap.current == "custom" && v == "auto")
                    || (cap.current == "auto" && v == "custom"))
                && cap.id == "asus.system.fan_mode";
            if !(manual || custom)
                || cap.source != "hwmon"
                || cap.device != "system"
                || !cap.choices.iter().any(|c| v == *c)
            {
                return Err(Failure::new(3, "Fan mode is not verified for this device"));
            }
        }
        "trackpoint_scroll" => {
            if state.simulated
                || cap.controller != "KWin"
                || cap.source != "org.kde.KWin.InputDevice"
                || cap.device != "trackpoint"
                || !v.is_boolean()
            {
                return Err(invalid());
            }
        }
        "display_privacy_guard" => {
            if !v.is_boolean()
                || cap.device != "internal"
                || (!state.simulated && (cap.controller != "thinkpad_acpi" || cap.source != "drm"))
            {
                return Err(invalid());
            }
        }
        "cpu_boost"
        | "trackpoint"
        | "touchpad"
        | "trackpoint_press_to_select"
        | "keyboard_thinklight"
        | "display_panel_overdrive"
        | "display_auto_brightness"
        | "rgb_lightbar" => {
            if !v.is_boolean() {
                return Err(invalid());
            }
        }
        "rgb_color" => {
            let rgb = v
                .as_str()
                .and_then(|s| s.strip_prefix('#'))
                .ok_or_else(invalid)?;
            if rgb.len() != 6 || !rgb.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(invalid());
            }
            if cap.device == "keyboard" {
                v = json!(format!("#{}", rgb.to_ascii_uppercase()));
            }
        }
        "gpu_switch" => {
            if !state.simulated && !native_graphics(cap) {
                return Err(Failure::new(3, "No verified graphics control path"));
            }
            if thinkpad_graphics(cap) && !matches!(v.as_str(), Some("hybrid" | "discrete")) {
                return Err(Failure::new(
                    3,
                    "This ThinkPad firmware offers only Hybrid and Discrete modes",
                ));
            }
            if !matches!(cap.current.as_str(), Some("eco" | "hybrid" | "discrete")) {
                return Err(Failure::new(12, "Cannot verify the active graphics mode"));
            }
            let target = graphics_target(state.ac_connected, &v)?;
            if !matches!(target.as_str(), Some("eco" | "hybrid" | "discrete"))
                || !cap.choices.iter().any(|mode| target == *mode)
                || (v == "auto" && !supports_auto(cap))
            {
                return Err(Failure::new(3, "Graphics mode unavailable on this device"));
            }
            if (cap.current == "discrete" && (v == "auto" || target == "eco"))
                || (cap.current == "eco" && target == "discrete")
            {
                return Err(Failure::new(
                    6,
                    "Switch to Hybrid before changing graphics mode",
                ));
            }
            if state.simulated {
                if target == "eco"
                    && cap.current != target
                    && (state.gpu.len() < 2
                        || !state
                            .gpu
                            .iter()
                            .any(|g| g.id == "igpu" && g.state == "active"))
                {
                    return Err(Failure::new(6, "No verified alternative display output"));
                }
            } else if cap.current != target {
                if state.ac_connected.is_none() {
                    return Err(Failure::new(6, "Cannot verify the current power source"));
                }
                if mux_change(&cap.current, &target) && state.ac_connected != Some(true) {
                    return Err(Failure::new(
                        6,
                        "Connect AC power before switching the GPU MUX",
                    ));
                }
            }
        }
        "firmware" | "performance_profile" | "rgb_effect" | "fan_curve" => {
            if !cap.choices.iter().any(|s| v == *s) {
                return Err(invalid());
            }
            if !state.simulated
                && (cap.kind == "fan_curve"
                    || (cap.kind == "firmware"
                        && (change.device.is_none() || !allowed_firmware(cap, &v))))
            {
                return Err(Failure::new(3, "No verified control path"));
            }
        }
        _ => return Err(Failure::new(3, "Unsupported control channel")),
    }
    Ok((cap, v))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn system_controls_require_the_named_platform_interface() {
        let mut state = Snapshot::default();
        for kind in ["boot_sound", "lid_resume", "mcu_powersave"] {
            let change = Change {
                kind: kind.into(),
                device: None,
                value: json!(true),
            };
            for (controller, source) in [
                ("asus-sci", "ATKACPI"),
                ("asus-nb-wmi", "sysfs"),
                ("asus-armoury", "sysfs"),
            ] {
                state.capabilities = vec![Capability {
                    id: format!("asus.{kind}"),
                    kind: kind.into(),
                    device: "system".into(),
                    source: source.into(),
                    controller: controller.into(),
                    current: json!(false),
                    status: Status::Available,
                    verified: true,
                    readable: true,
                    writable: true,
                    ..Default::default()
                }];
                assert!(prepare(&state, &change).is_ok());
                state.capabilities[0].source = if source == "sysfs" {
                    "ATKACPI"
                } else {
                    "sysfs"
                }
                .into();
                assert!(prepare(&state, &change).is_err());
                state.capabilities[0].source = source.into();
                state.capabilities[0].id = "asus.other".into();
                assert!(prepare(&state, &change).is_err());
            }
        }
    }
    #[test]
    fn thinkpad_options_only_accept_their_own_firmware_values() {
        for source in ["think-lmi", "Lenovo BIOS WMI"] {
            for key in ["KeyboardBeep", "StartupOptionKeys"] {
                assert!(firmware_value(source, key, "Disable"));
                assert!(firmware_value(source, key, "Enable"));
                assert!(!firmware_value(source, key, "Automatic"));
            }
            assert!(firmware_value(source, "CPUPowerManagement", "Automatic"));
            assert!(!firmware_value(source, "CPUPowerManagement", "Enable"));
            assert!(!firmware_value(source, "BootDeviceListF12Option", "Enable"));
        }
    }
    #[test]
    fn laptop_commands_are_bound_to_the_driver_and_board_range() {
        let mut state = Snapshot {
            ac_connected: Some(true),
            capabilities: vec![Capability {
                kind: "cpu_power_limit".into(),
                id: "asus.ppt_pl1_spl".into(),
                source: "ATKACPI".into(),
                controller: "asus-sci".into(),
                device: "ppt_pl1_spl".into(),
                persistence: "command".into(),
                verified: true,
                writable: true,
                status: Status::Available,
                min: Some(15),
                max: Some(55),
                step: Some(5),
                ..Default::default()
            }],
            ..Default::default()
        };
        let prepare_limit = |s: &Snapshot, value| {
            prepare(
                s,
                &Change {
                    kind: "cpu_power_limit".into(),
                    device: None,
                    value,
                },
            )
        };
        assert!(prepare_limit(&state, json!(35)).is_ok());
        for value in [
            json!(14),
            json!(56),
            json!(32),
            json!("default"),
            json!(40.5),
        ] {
            assert!(prepare_limit(&state, value).is_err());
        }
        state.ac_connected = Some(false);
        assert!(prepare_limit(&state, json!(35)).is_err());
        state.ac_connected = Some(true);
        state.capabilities[0].source = "HID".into();
        assert!(prepare_limit(&state, json!(35)).is_err());
        state.capabilities[0].source = "ATKACPI".into();
        state.capabilities[0].persistence = "runtime".into();
        assert!(prepare_limit(&state, json!(35)).is_err());
        state.capabilities[0].readable = true;
        state.capabilities[0].controller = "asus-armoury".into();
        state.capabilities[0].source = "sysfs".into();
        state.capabilities[0].current = json!(30);
        state.capabilities[0].default = json!(35);
        assert_eq!(prepare_limit(&state, json!("default")).unwrap().desired, 35);
        state.capabilities[0].device = "nv_tgp".into();
        assert!(prepare_limit(&state, json!(35)).is_err());
    }

    #[test]
    fn untrusted_ranges_and_channels() {
        let mut state = Snapshot::default();
        let change = Change {
            kind: "keyboard_backlight".into(),
            device: None,
            value: json!(2),
        };
        state.capabilities.push(Capability {
            id: "led".into(),
            kind: change.kind.clone(),
            current: json!(0),
            min: Some(0),
            max: Some(4),
            step: Some(2),
            readable: true,
            writable: true,
            verified: true,
            status: Status::Available,
            ..Default::default()
        });
        assert!(prepare(&state, &change).is_ok());
        for value in [json!(-2), json!(3), json!(6), json!("2"), json!(2.1)] {
            assert_eq!(
                prepare(
                    &state,
                    &Change {
                        value,
                        ..change.clone()
                    }
                )
                .unwrap_err()
                .code,
                2
            );
        }
        state.capabilities[0].verified = false;
        assert!(prepare(&state, &change).is_err());
        state.capabilities.push(state.capabilities[0].clone());
        assert_eq!(prepare(&state, &change).unwrap_err().code, 2);
    }
}
