//! Convert untrusted requests into unambiguous operations against a fresh registry.
use super::control::{Control, GraphicsMode};
use crate::core::{Action, Capability, Change, Failure, Request, Response, Snapshot, Status};
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct Operation {
    pub capability: Capability,
    pub control: Control,
}

impl Operation {
    pub fn desired(&self) -> Value {
        self.control.value()
    }

    pub(crate) fn command_confirmation(&self) -> &str {
        if aura(&self.capability)
            && let Control::Effect(effect) = &self.control
            && matches!(effect.as_str(), "static" | "breathing" | "flashing")
        {
            return "Uses white on the motherboard and its lighting headers";
        }
        &self.capability.condition
    }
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

/// Channels that the Windows laptop client can dispatch in the desktop session.
/// The same list drives the tray and the detail views. It grants no access.
pub(crate) fn laptop_channel(kind: &str, device: Option<&str>) -> bool {
    match kind {
        "rgb_color" | "rgb_effect" => device == Some("keyboard"),
        "gpu_switch"
        | "performance_profile"
        | "thermal_profile"
        | "cpu_boost"
        | "cpu_power_limit"
        | "gpu_power_limit"
        | "gpu_temperature_target"
        | "display_brightness"
        | "keyboard_backlight"
        | "firmware"
        | "display_panel_overdrive"
        | "display_auto_brightness"
        | "display_mini_led"
        | "rgb_lightbar"
        | "boot_sound"
        | "mcu_powersave"
        | "lid_resume"
        | "battery_charge_threshold"
        | "battery_charge_limit"
        | "battery_full" => true,
        _ => false,
    }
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

fn allowed_firmware(cap: &Capability, value: &str) -> bool {
    let windows = cap.controller == "Lenovo BIOS WMI" && cap.source == "Lenovo_BiosSetting";
    let linux = cap.controller == "think-lmi" && cap.source == "firmware-attributes";
    if !cap.reboot || !(windows || linux) {
        return false;
    }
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
    let Control::Graphics(mode) = Control::decode("gpu_switch", desired.clone())? else {
        return Err(invalid());
    };
    Ok(json!(mode.target(power)?))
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

const AURA_EFFECTS: [&str; 6] = [
    "off",
    "static",
    "breathing",
    "flashing",
    "spectrum_cycle",
    "rainbow",
];
pub(crate) const AURA_CONTROLLER: &str = "ASUS Aura";
const AURA_COLOR: &str = "Sets a static color on the motherboard and its lighting headers";
const AURA_EFFECT: &str = "Applies to the motherboard and its lighting headers";

pub(crate) fn aura_controls(updated_at: u64) -> [Capability; 2] {
    [("rgb_effect", AURA_EFFECT), ("rgb_color", AURA_COLOR)].map(|(kind, notice)| Capability {
        id: format!("asus.motherboard.{kind}"),
        device: "motherboard".into(),
        kind: kind.into(),
        source: "HID".into(),
        controller: AURA_CONTROLLER.into(),
        persistence: "command".into(),
        updated_at,
        writable: true,
        verified: true,
        status: Status::Available,
        condition: notice.into(),
        choices: if kind == "rgb_effect" {
            AURA_EFFECTS.map(str::to_owned).into()
        } else {
            Vec::new()
        },
        ..Default::default()
    })
}

pub fn aura(cap: &Capability) -> bool {
    cap.device == "motherboard"
        && cap.controller == AURA_CONTROLLER
        && cap.source == "HID"
        && matches!(
            (cap.kind.as_str(), cap.id.as_str()),
            ("rgb_color", "asus.motherboard.rgb_color")
                | ("rgb_effect", "asus.motherboard.rgb_effect")
        )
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

pub(crate) const ROG_UNCONFIRMED: &str =
    "Firmware support unconfirmed. This change may have no effect.";
pub(crate) const ROG_EFFECTS: [&str; 3] = ["white_breathing", "spectrum_cycle", "wave"];

/// A few documented ASUS commands have no matching getter. Never use a
/// failed read of a normally readable control as a write-only fallback.
pub fn asus_command(cap: &Capability) -> bool {
    if cap.persistence != "command" || cap.readable || !cap.current.is_null() || cap.restorable {
        return false;
    }
    if aura(cap) {
        return true;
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
            ("ATKACPI" | "AsusAtkWmi_WMNB", "thermal_profile") => cap.device == "system",
            ("HID", "keyboard_backlight" | "rgb_color" | "rgb_effect") => cap.device == "keyboard",
            _ => false,
        }
}

pub(super) fn command_channel(state: &Snapshot, cap: &Capability) -> bool {
    asus_command(cap) && (!state.simulated || aura(cap))
}

pub(crate) fn matches_change_preview(state: &Snapshot, change: &Change, row: &Value) -> bool {
    let Ok(op) = prepare_set(state, change) else {
        return false;
    };
    let cap = &op.capability;
    row["status"] == "preview"
        && row["kind"] == cap.kind
        && row["device"] == cap.device
        && row.get("previous") == Some(&cap.current)
        && row["desired"] == op.desired()
        && (!manual_only(&op) || row["manual_only"] == true)
        && (!asus_command(cap)
            || (row["command"] == true
                && (cap.condition.is_empty() || row["confirmation"] == op.command_confirmation())))
}

pub fn manual_only(op: &Operation) -> bool {
    asus_command(&op.capability)
        || power_channel(&op.capability)
        || (matches!(&op.control, Control::FanMode(mode) if mode == "custom"))
}

pub(crate) fn integer(cap: &Capability, number: i64) -> Result<(), Failure> {
    let (Some(min), Some(max), Some(step)) = (cap.min, cap.max, cap.step) else {
        return Err(Failure::new(12, "Missing hardware limits"));
    };
    if step <= 0 || !(min..=max).contains(&number) || number.abs_diff(min) % step as u64 != 0 {
        return Err(invalid());
    }
    Ok(())
}

fn charge_limits(
    state: &Snapshot,
    cap: &Capability,
    command: bool,
    start: Option<u8>,
    end: u8,
) -> Result<(), Failure> {
    let battery = state
        .batteries
        .iter()
        .find(|b| b.id == cap.device)
        .ok_or_else(|| Failure::new(12, "Battery identity unavailable"))?;
    integer(cap, i64::from(end))?;
    if let Some(value) = start {
        integer(cap, i64::from(value))?;
    }
    let start = start.or(battery.start);
    if command && (state.batteries.len() != 1 || !matches!(end, 60 | 80 | 100)) {
        return Err(invalid());
    }
    if !(1..=100).contains(&end) || start.is_some_and(|s| s >= end) {
        return Err(invalid());
    }
    if !state.simulated
        && cap.controller == "thinkpad_acpi"
        && state
            .batteries
            .iter()
            .any(|other| other.id != battery.id && other.start == start && other.end == Some(end))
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
    Ok(())
}

/// A direct "auto" request on these laptops restores firmware fan control.
/// The preview and the eventual write must resolve the same channel.
pub(crate) fn prepare_set(state: &Snapshot, change: &Change) -> Result<Operation, Failure> {
    if change.kind == "fan_curve"
        && change.value == "auto"
        && !state.simulated
        && state.capabilities.iter().any(|cap| {
            cap.kind == "fan_mode"
                && matches!(
                    cap.controller.as_str(),
                    "thinkpad_acpi" | "asus_custom_fan_curve"
                )
        })
    {
        return prepare(
            state,
            &Change {
                kind: "fan_mode".into(),
                ..change.clone()
            },
        );
    }
    prepare(state, change)
}

pub fn prepare(state: &Snapshot, change: &Change) -> Result<Operation, Failure> {
    let (capability, control) = validate(state, change)?;
    Ok(Operation {
        capability: capability.clone(),
        control,
    })
}

/// Check an offered value without copying the entire device and its list of
/// supported levels. Only prepared operations need their own capability.
pub(crate) fn validate<'a>(
    state: &'a Snapshot,
    change: &Change,
) -> Result<(&'a Capability, Control), Failure> {
    let mut candidates = state.capabilities.iter().filter(|cap| {
        cap.kind == change.kind && change.device.as_ref().is_none_or(|id| &cap.device == id)
    });
    let cap = candidates
        .next()
        .ok_or_else(|| Failure::new(3, "Device or capability not supported"))?;
    if candidates.next().is_some() {
        return Err(Failure::new(2, "Ambiguous target. Specify --device"));
    }
    let command = command_channel(state, cap);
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
    if power_channel(cap) && v == "default" {
        v = cap.default.clone();
    }
    if cap.kind == "keyboard_backlight" && v == "on" {
        v = json!(cap.max);
    }
    use Control::*;
    let mut control = Control::decode(&cap.kind, v)?;
    match &mut control {
        CpuPower(limit) | GpuPower(limit) | GpuTemperature(limit) => {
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
            integer(cap, *limit)?;
        }
        Thermal(mode) => {
            if !command
                || !matches!(mode.as_str(), "silent" | "balanced" | "turbo")
                || !cap.choices.contains(mode)
                || (mode == "turbo" && state.ac_connected != Some(true))
            {
                return Err(invalid());
            }
        }
        Backlight(level) => {
            integer(cap, *level)?;
            if command && !(0..=3).contains(level) {
                return Err(invalid());
            }
        }
        ChargeLimit(end) => charge_limits(state, cap, command, None, *end)?,
        ChargeThresholds([start, end]) => charge_limits(state, cap, command, Some(*start), *end)?,
        Brightness(percent) => {
            if !(1..=100).contains(percent)
                || cap.device != "internal"
                || (!state.simulated
                    && cap.source != "backlight"
                    && !(cap.controller == "Windows" && cap.source == "WmiMonitorBrightness"))
                || !cap.choices.contains(&percent.to_string())
            {
                return Err(invalid());
            }
        }
        BootSound(_) | McuPowersave(_) | LidResume(_) => {
            if cap.device != "system"
                || (!state.simulated
                    && (!matches!(
                        (cap.controller.as_str(), cap.source.as_str()),
                        ("asus-armoury" | "asus-nb-wmi", "sysfs") | ("asus-sci", "ATKACPI")
                    ) || cap.id != format!("asus.{}", cap.kind)))
            {
                return Err(invalid());
            }
        }
        RefreshRate(value) | MiniLed(value) => {
            if cap.kind == "display_refresh_rate" && !state.simulated && !desktop_refresh(cap) {
                return Err(invalid());
            }
            if !cap.choices.contains(&value.to_string()) {
                return Err(invalid());
            }
        }
        TrackpointSensitivity(value) | TrackpointSpeed(value) => {
            integer(cap, *value)?;
        }
        PauseCharge(enabled) | FullCharge(enabled) => {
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
                if *enabled && state.ac_connected != Some(true) {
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
            if *enabled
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
        PumpMode(mode) | FanCurve(mode) if !state.simulated || strix_header(cap) => {
            if !super::strix(state) || !strix_header(cap) || change.device.is_none() {
                return Err(Failure::new(
                    3,
                    "Select a verified STRIX header using --device",
                ));
            }
            if !cap.choices.contains(mode)
                || (cap.kind == "pump_mode" && !matches!(mode.as_str(), "auto" | "boost"))
                || (cap.current == "auto") == (mode == "auto")
            {
                return Err(invalid());
            }
        }
        FanMode(mode) => {
            let manual =
                cap.controller == "thinkpad_acpi" && cap.current == "manual" && mode == "auto";
            let custom = cap.controller == "asus_custom_fan_curve"
                && ((cap.current == "custom" && mode == "auto")
                    || (cap.current == "auto" && mode == "custom"))
                && cap.id == "asus.system.fan_mode";
            if !(manual || custom)
                || cap.source != "hwmon"
                || cap.device != "system"
                || !cap.choices.contains(mode)
            {
                return Err(Failure::new(3, "Fan mode is not verified for this device"));
            }
        }
        TrackpointScroll(_) => {
            if state.simulated
                || cap.controller != "KWin"
                || cap.source != "org.kde.KWin.InputDevice"
                || cap.device != "trackpoint"
            {
                return Err(invalid());
            }
        }
        PrivacyGuard(_) => {
            if cap.device != "internal"
                || (!state.simulated && (cap.controller != "thinkpad_acpi" || cap.source != "drm"))
            {
                return Err(invalid());
            }
        }
        CpuBoost(_) | Trackpoint(_) | Touchpad(_) | TrackpointPress(_) | ThinkLight(_)
        | PanelOverdrive(_) | AutoBrightness(_) | Lightbar(_) => {}
        Color(color) => {
            let rgb = color.strip_prefix('#').ok_or_else(invalid)?;
            if rgb.len() != 6 || !rgb.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(invalid());
            }
            if cap.device == "keyboard" || aura(cap) {
                color.make_ascii_uppercase();
            }
        }
        Graphics(mode) => {
            if !state.simulated && !native_graphics(cap) {
                return Err(Failure::new(3, "No verified graphics control path"));
            }
            if thinkpad_graphics(cap)
                && !matches!(mode, GraphicsMode::Hybrid | GraphicsMode::Discrete)
            {
                return Err(Failure::new(
                    3,
                    "This ThinkPad firmware offers only Hybrid and Discrete modes",
                ));
            }
            if !matches!(cap.current.as_str(), Some("eco" | "hybrid" | "discrete")) {
                return Err(Failure::new(12, "Cannot verify the active graphics mode"));
            }
            let target = json!(mode.target(state.ac_connected)?);
            if !matches!(target.as_str(), Some("eco" | "hybrid" | "discrete"))
                || !cap.choices.iter().any(|mode| target == *mode)
                || (*mode == GraphicsMode::Auto && !supports_auto(cap))
            {
                return Err(Failure::new(3, "Graphics mode unavailable on this device"));
            }
            if (cap.current == "discrete" && (*mode == GraphicsMode::Auto || target == "eco"))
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
        Firmware(value) | Performance(value) | Effect(value) | FanCurve(value) => {
            if !cap.choices.contains(value) {
                return Err(invalid());
            }
            if command && cap.kind == "rgb_effect" {
                let effects: &[&str] = if aura(cap) {
                    &AURA_EFFECTS
                } else {
                    &ROG_EFFECTS
                };
                if !effects.contains(&value.as_str()) {
                    return Err(invalid());
                }
            }
            if !state.simulated
                && (cap.kind == "fan_curve"
                    || (cap.kind == "firmware"
                        && (change.device.is_none() || !allowed_firmware(cap, value))))
            {
                return Err(Failure::new(3, "No verified control path"));
            }
        }
        PumpMode(_) => return Err(Failure::new(3, "Unsupported control channel")),
    }
    Ok((cap, control))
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
    fn rog_commands_are_bound_to_their_interface_and_target() {
        for (kind, device, source, valid, invalid) in [
            (
                "thermal_profile",
                "system",
                "AsusAtkWmi_WMNB",
                json!("silent"),
                json!("turbo"),
            ),
            ("keyboard_backlight", "keyboard", "HID", json!(3), json!(4)),
            (
                "rgb_color",
                "keyboard",
                "HID",
                json!("#FFFFFF"),
                json!("#XYZ"),
            ),
            (
                "rgb_effect",
                "keyboard",
                "HID",
                json!("wave"),
                json!("custom"),
            ),
        ] {
            let mut state = Snapshot::default();
            state.capabilities.push(Capability {
                id: format!("asus.{kind}"),
                kind: kind.into(),
                device: device.into(),
                source: source.into(),
                controller: "asus-sci".into(),
                persistence: "command".into(),
                status: Status::Available,
                verified: true,
                writable: true,
                min: Some(0),
                max: Some(4),
                step: Some(1),
                choices: ["silent", "turbo", "wave", "custom"]
                    .map(str::to_owned)
                    .into(),
                ..Default::default()
            });
            let change = |value| Change {
                kind: kind.into(),
                device: Some(device.into()),
                value,
            };
            let op = prepare(&state, &change(valid.clone())).unwrap();
            assert!(manual_only(&op));
            assert!(prepare(&state, &change(invalid)).is_err());
            let cap = &mut state.capabilities[0];
            cap.source = if source == "HID" {
                "AsusAtkWmi_WMNB"
            } else {
                "HID"
            }
            .into();
            assert!(!asus_command(cap));
            cap.source = source.into();
            cap.device = "motherboard".into();
            assert!(!asus_command(cap));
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
        assert_eq!(
            prepare_limit(&state, json!("default")).unwrap().desired(),
            35
        );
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
