//! Build the panel and native menu from the same hardware snapshot.
use crate::core::{
    Action, Capability, Change, Sensor, Snapshot, Status,
    control::Control,
    cooling::Curve,
    guidance::{Access, Reason, can_control, inspect as channel_access},
    safety,
};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::borrow::Cow;

use super::{
    BatteryState, BoardState, Choice, CurvePoint, Flyout, GraphicsState, Group, HomeItem,
    LightState, Metric, QuickState, Reading, Row, Tray, Words, history::History,
};

#[path = "automation.rs"]
pub(super) mod automation;
#[path = "battery.rs"]
mod battery;
#[path = "diagnostics.rs"]
mod diagnostics;
#[path = "quick.rs"]
pub(super) mod quick;
pub use quick::render_flyout;
#[path = "shortcuts.rs"]
pub(super) mod shortcuts;

pub fn new_flyout() -> Result<Flyout, slint::PlatformError> {
    let ui = Flyout::new()?;
    super::fonts::install_han_fallbacks(&mut slint::fontique_012::shared_collection());
    if cfg!(windows) {
        ui.set_numerals("Consolas".into());
    }
    ui.global::<Words>().on_localize(localize);
    ui.on_match_tools(super::directory::matches);
    ui.on_starts_query(|text| text.starts_with(char::is_alphanumeric));
    ui.on_find_tool(super::directory::find);
    ui.on_browse_tools(super::directory::browse);
    ui.on_result_links(super::receipt::links);
    // Sheets share one native window. A stationary pointer otherwise leaves
    // the covered control's tooltip (or its delay timer) alive over the sheet.
    let weak = ui.as_weak();
    ui.on_clear_hover(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerExited);
        }
    });
    super::editor::bind(&ui);
    super::profiles::bind(&ui);
    Ok(ui)
}

pub fn localize(key: SharedString, chinese: bool) -> SharedString {
    let localized = crate::i18n::translate(&key, chinese);
    if localized == key.as_str() {
        key
    } else {
        localized.as_ref().into()
    }
}

// Windows supplies an opaque battery token for matching writes and recovery.
// Only presentation uses the current pack order. Keep actual slot names (BAT0,
// BAT1, etc.) on platforms which expose them.
pub(super) fn device_key<'a>(s: Option<&Snapshot>, device: &'a str) -> Cow<'a, str> {
    if !device.starts_with("battery-") {
        return device.into();
    }
    if let Some(s) = s
        && s.batteries.len() > 1
        && let Some(index) = s.batteries.iter().position(|pack| pack.id == device)
    {
        return format!("Battery {}", index + 1).into();
    }
    "battery".into()
}

pub(super) fn device_label(ui: &Flyout, s: &Snapshot, device: &str) -> String {
    ui.global::<Words>()
        .invoke_title(device_key(Some(s), device).as_ref().into())
        .to_string()
}

pub(super) fn sensor_name(s: &Snapshot, sensor: &Sensor) -> SharedString {
    if sensor.device.starts_with("battery-")
        && let Some(suffix) = sensor.name.strip_prefix(&sensor.device)
    {
        let key = device_key(Some(s), &sensor.device);
        let name = if key == "battery" { "Battery" } else { &key };
        return format!("{name}{suffix}").into();
    }
    sensor.name.as_str().into()
}

// Alert history may still reference a Windows sensor after its pack is gone.
fn alert_text<'a>(ui: &Flyout, s: &Snapshot, text: &'a str) -> Cow<'a, str> {
    if let Some(start) = text.find("battery-")
        && let Some((id, _)) = text[start..].split_once('.')
        && let Some(key) = id.strip_prefix("battery-")
        && key.len() == 16
        && key.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return text.replacen(id, &device_label(ui, s, id), 1).into();
    }
    text.into()
}

pub fn model<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items.into_iter().collect::<Vec<_>>()))
}

// Rebuilding every repeater on each poll loses keyboard focus and can interrupt
// button clicks. In a stable topology, only notify Slint of changed readings.
pub(super) fn refresh<T: Clone + PartialEq + 'static>(
    previous: ModelRc<T>,
    next: Vec<T>,
) -> ModelRc<T> {
    if previous.row_count() != next.len() {
        return model(next);
    }
    for (i, item) in next.into_iter().enumerate() {
        if previous.row_data(i).as_ref() != Some(&item) {
            previous.set_row_data(i, item);
        }
    }
    previous
}

pub fn reading(v: Option<f64>, unit: &str) -> String {
    match v.filter(|n| n.is_finite()) {
        None => "—".to_owned(),
        Some(v) if v.fract() == 0. => format!("{v:.0}"),
        Some(v) if matches!(unit, "V" | "A") => format!("{v:.3}"),
        Some(v) => format!("{v:.1}"),
    }
}

fn value(v: Option<f64>, unit: &str) -> String {
    let mut result = reading(v, unit);
    if v.is_some_and(f64::is_finite) {
        result.push_str(unit);
    }
    result
}

pub(super) fn local_time(timestamp: u64) -> Option<chrono::DateTime<chrono::Local>> {
    if timestamp == 0 {
        return None;
    }
    let utc = chrono::DateTime::from_timestamp_millis(timestamp.try_into().ok()?)?;
    Some(utc.with_timezone(&chrono::Local))
}

#[test]
fn timestamps_use_the_local_zone_at_the_time_of_the_observation() {
    use chrono::TimeZone;
    let sample = 1_741_501_800_000;
    let time = local_time(sample).unwrap();
    let expected = chrono::Local.timestamp_millis_opt(sample as i64).unwrap();
    assert_eq!(time.naive_local(), expected.naive_local());
    assert!(local_time(0).is_none() && local_time(u64::MAX).is_none());
}

pub fn raw(v: &Value) -> String {
    match v {
        Value::Null => "—".into(),
        Value::String(s) => s.clone(),
        Value::Bool(true) => "enabled".into(),
        Value::Bool(false) => "disabled".into(),
        _ => v.to_string(),
    }
}

/// Share eligibility between the keyboard hint and the gesture handler.
/// The owner still verifies the requested change and any automation conflict.
pub(super) fn reversible_level(state: &Snapshot, cap: &Capability) -> bool {
    // Linux can restore an advertised percentage even when firmware steps
    // preclude the bit-exact rollback required by a multi-setting batch.
    let percent = cap.kind == "display_brightness" && cap.source == "backlight";
    matches!(
        cap.kind.as_str(),
        "display_brightness" | "keyboard_backlight"
    ) && !cap.device.is_empty()
        && can_control(state, cap)
        && cap.readable
        && !cap.reboot
        && !safety::asus_command(cap)
        && (cap.restorable || percent)
        && cap.condition.is_empty()
        && cap.current.is_i64()
        && safety::validate(
            state,
            &Change {
                kind: cap.kind.clone(),
                device: Some(cap.device.clone()),
                value: cap.current.clone(),
            },
        )
        .is_ok()
}

pub(super) fn control_text(kind: &str, value: &Value) -> String {
    match kind {
        // A failed write or a saved profile can lack a matching capability.
        "performance_profile" if value.as_str().is_some_and(|v| v.starts_with("scheme-")) => {
            "custom_plan".into()
        }
        "battery_charge_limit" | "display_brightness" if value.is_number() => format!("{value}%"),
        "battery_charge_threshold" if value.as_array().is_some_and(|v| v.len() == 2) => {
            format!("{} – {}%", value[0], value[1])
        }
        "display_refresh_rate" if value.is_number() => format!("{value} Hz"),
        _ => raw(value),
    }
}

fn row(name: &str, detail: &str, value: &str) -> Row {
    Row {
        name: name.into(),
        detail: detail.into(),
        value: value.into(),
        ..Default::default()
    }
}

pub fn custom_curve(name: &str) -> bool {
    !matches!(name, "auto" | "silent" | "airflow")
}

pub(super) fn token(action: &Action) -> SharedString {
    serde_json::to_string(action).unwrap_or_default().into()
}

pub(super) fn choice(label: &str, action: Action, selected: bool) -> Choice {
    Choice {
        // User-defined names can also be translation keys, e.g. "quiet".
        literal: match &action {
            Action::ProfileApply { name } => {
                !crate::core::profile::BUILTINS.contains(&name.as_str())
            }
            Action::CurveShow { name } => custom_curve(name),
            Action::Set { change } if change.kind == "fan_curve" => {
                change.value.as_str().is_some_and(custom_curve)
            }
            _ => false,
        },
        label: label.into(),
        token: token(&action),
        selected,
    }
}

pub(super) fn power_range(ui: &Flyout, cap: &Capability) -> Option<String> {
    if !matches!(
        cap.kind.as_str(),
        "cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target"
    ) {
        return None;
    }
    let (min, max, step) = (cap.min?, cap.max?, cap.step?);
    let title = |key: &str| ui.global::<Words>().invoke_title(key.into());
    Some(format!(
        "{min}–{max} {}   ·   {} {step}",
        cap.unit,
        title("step")
    ))
}

pub(super) fn candidates(s: &Snapshot, cap: &Capability) -> Vec<Value> {
    if !can_control(s, cap) || !cap.writable || !cap.verified || cap.status != Status::Available {
        return Vec::new();
    }
    let mut values: Vec<Value> = match cap.kind.as_str() {
        "cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target" => {
            let mut limits = vec![json!(cap.min), cap.default.clone(), cap.current.clone()];
            limits.retain(Value::is_number);
            limits.sort_by_key(Value::as_i64);
            limits
        }
        "battery_charge_limit" => vec![json!(60), json!(80), json!(100)],
        "battery_charge_threshold" => vec![json!([40, 60]), json!([40, 80]), json!([60, 80])],
        "trackpoint_sensitivity" | "trackpoint_speed" => {
            [32, 64, 128, 192, 255].map(Value::from).into()
        }
        "display_brightness" => {
            let levels = display_levels(s, cap);
            if levels.len() <= 4 {
                levels.into_iter().map(Value::from).collect()
            } else {
                [25, 50, 75, 100]
                    .into_iter()
                    .filter_map(|target| levels.iter().min_by_key(|v| v.abs_diff(target)).copied())
                    .map(Value::from)
                    .collect()
            }
        }
        "keyboard_backlight" => {
            let (Some(low), Some(high), Some(step)) = (cap.min, cap.max, cap.step) else {
                return Vec::new();
            };
            if step <= 0 || low < 0 || high < low {
                return Vec::new();
            }
            let steps = (high - low) / step;
            let count = steps.clamp(1, 4);
            (0..=count)
                .map(|n| json!(low + (steps.saturating_mul(n) / count) * step))
                .collect()
        }
        "battery_full" | "battery_pause" => cap
            .current
            .as_bool()
            .map(|v| vec![json!(!v)])
            .unwrap_or_default(),
        "display_privacy_guard"
        | "boot_sound"
        | "mcu_powersave"
        | "lid_resume"
        | "trackpoint_scroll"
        | "cpu_boost"
        | "trackpoint"
        | "touchpad"
        | "trackpoint_press_to_select"
        | "keyboard_thinklight"
        | "display_panel_overdrive"
        | "display_auto_brightness"
        | "rgb_lightbar" => vec![json!(true), json!(false)],
        "rgb_color" => vec![
            json!("#66C8BA"),
            json!("#E5B567"),
            json!("#94B6FF"),
            json!("#FFFFFF"),
        ],
        "display_refresh_rate" => display_levels(s, cap)
            .into_iter()
            .map(Value::from)
            .collect(),
        "display_mini_led" => cap
            .choices
            .iter()
            .filter_map(|n| n.parse::<u32>().ok().map(Value::from))
            .collect(),
        _ => cap.choices.iter().map(|c| json!(c)).collect(),
    };
    values.dedup();
    values
}

pub(super) fn windows_power_plan(cap: &Capability) -> bool {
    cap.kind == "performance_profile" && cap.controller == "Windows Power API"
}

fn plan_name<'a>(cap: &'a Capability, key: &str) -> Option<&'a str> {
    if !windows_power_plan(cap) || !key.starts_with("scheme-") {
        return None;
    }
    let name = cap.choice_labels.get(key)?.trim();
    if name.is_empty()
        || name.contains(char::is_control)
        || name
            .chars()
            .any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        || name.split_whitespace().any(|word| {
            let id = word.trim_matches(['{', '}']).trim_start_matches("scheme-");
            id.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit())
                && id.bytes().filter(u8::is_ascii_hexdigit).count() == 32
        })
    {
        return None;
    }
    Some(name)
}

// Use a stable ordinal, never a GUID fragment, to distinguish plans with
// identical names or missing metadata on older services.
fn plan_number(cap: &Capability, key: &str) -> usize {
    1 + cap
        .choices
        .iter()
        .filter(|k| k.starts_with("scheme-") && k.as_str() < key)
        .count()
}

pub(super) fn plan_label(cap: &Capability, key: &str) -> Option<String> {
    let name = plan_name(cap, key)?;
    let duplicate = cap.choices.iter().any(|other| {
        other != key && plan_name(cap, other).is_some_and(|n| n.eq_ignore_ascii_case(name))
    });
    Some(if duplicate {
        format!("{name} · {}", plan_number(cap, key))
    } else {
        name.to_owned()
    })
}

pub(super) fn named_plan(cap: &Capability, value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|key| plan_name(cap, key).is_some())
}

pub(super) fn backlight_label(cap: &Capability, value: &Value) -> Option<&'static str> {
    if cap.kind != "keyboard_backlight"
        || (cap.min, cap.max, cap.step) != (Some(0), Some(3), Some(1))
    {
        return None;
    }
    match value.as_u64()? {
        0 => Some("off"),
        1 => Some("backlight_low"),
        2 => Some("backlight_mid"),
        3 => Some("backlight_high"),
        _ => None,
    }
}

pub(super) fn control_label(cap: &Capability, value: &Value) -> String {
    if windows_power_plan(cap)
        && let Some(key) = value.as_str().filter(|s| s.starts_with("scheme-"))
    {
        if let Some(name) = plan_label(cap, key) {
            return name;
        }
        if cap.choices.iter().any(|k| k == key)
            && cap
                .choices
                .iter()
                .any(|k| k != key && k.starts_with("scheme-"))
        {
            return format!("Custom power plan {}", plan_number(cap, key));
        }
    }
    backlight_label(cap, value)
        .map(str::to_owned)
        .unwrap_or_else(|| control_text(&cap.kind, value))
}

fn channel_change(cap: &Capability, value: Value) -> Change {
    Change {
        kind: cap.kind.clone(),
        device: Some(cap.device.clone()),
        value,
    }
}

fn controls(s: &Snapshot, cap: &Capability) -> Vec<Choice> {
    candidates(s, cap)
        .into_iter()
        .filter_map(|value| {
            let change = channel_change(cap, value);
            // The service revalidates against fresh hardware state before writing.
            safety::validate(s, &change).ok()?;
            let label = match cap.kind.as_str() {
                "battery_pause" if change.value == true => "pause".into(),
                "battery_pause" => "resume".into(),
                "fan_curve" | "pump_mode"
                    if safety::strix_header(cap) && change.value == "auto" =>
                {
                    "restore".into()
                }
                "battery_full" if change.value == true => "full".into(),
                "battery_full" => "restore".into(),
                "keyboard_backlight" | "performance_profile" => control_label(cap, &change.value),
                _ if change.value == true => "enable".into(),
                _ if change.value == false => "disable".into(),
                "cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target" => {
                    format!("{} {}", change.value, cap.unit)
                }
                _ => control_text(&cap.kind, &change.value),
            };
            let selected = cap.current == change.value && !super::editor::stored_color(cap);
            let literal = named_plan(cap, &change.value);
            let mut option = choice(&label, Action::Set { change }, selected);
            option.literal |= literal;
            Some(option)
        })
        .collect()
}

// The Windows ASUS provider omits Turbo from this command when AC is
// absent or unknown. A status change can precede the next firmware probe.
pub(super) fn turbo_needs_ac(s: &Snapshot, cap: &Capability) -> bool {
    cap.kind == "thermal_profile"
        && s.ac_connected != Some(true)
        && (cap.choices == ["silent", "balanced"] || cap.choices == ["silent", "balanced", "turbo"])
        && channel_access(s, cap, false) == Access::Command
}

// Keep display-only choices out of the native menu and saved profiles.
fn panel_notice(s: &Snapshot, cap: &Capability, buttons: &mut Vec<Choice>) -> Option<&'static str> {
    if turbo_needs_ac(s, cap) && buttons.len() == 2 {
        buttons.push(Choice {
            label: "turbo".into(),
            ..Default::default()
        });
        return Some("turbo_ac");
    }
    None
}

pub(super) fn target_page(kind: &str) -> &'static str {
    match kind {
        "profile" => "profiles",
        "rule" => "automation",
        _ => capability_page(kind),
    }
}

pub(super) fn capability_page(kind: &str) -> &'static str {
    match kind {
        "system_driver" | "boot_sound" | "lid_resume" | "mcu_powersave" => "board",
        "charge_mode" => "battery",
        "thermal_profile" | "performance_profile" | "cpu_boost" | "cpu_power_limit" => {
            "performance"
        }
        _ if kind.starts_with("gpu_") => "gpu",
        _ if kind.starts_with("fan_") || kind.starts_with("pump_") => "cooling",
        _ if kind.starts_with("keyboard_") || kind.starts_with("rgb_") => "light",
        _ if kind == "touchpad" || kind.starts_with("trackpoint") => "input",
        _ if kind.starts_with("display_") => "display",
        "firmware" | "firmware_pending_reboot" => "firmware",
        _ if kind.starts_with("battery_") => "battery",
        _ => "diagnostics",
    }
}

// The directory and detail pages must agree on which controls can be
// addressed individually. Graphics routing has its own dedicated panel.
pub(super) fn channel_page(cap: &Capability) -> Option<&'static str> {
    let page = capability_page(&cap.kind);
    if cap.status == Status::Unsupported
        || cap.id.starts_with("monitor.")
        || matches!(
            cap.kind.as_str(),
            "gpu_monitoring" | "gpu_switch" | "gpu_policy" | "gpu_pending"
        )
        || (cap.kind == "rgb_color" && safety::aura(cap) && !cap.writable)
        || (cap.source == "nct6775"
            && matches!(
                cap.kind.as_str(),
                "fan_pwm" | "pump_pwm" | "fan_curve_points" | "pump_curve_points"
            ))
    {
        return None;
    }
    Some(page)
}

pub(super) fn channel_title(cap: &Capability) -> &str {
    if windows_power_plan(cap) {
        "windows.power_scheme"
    } else if safety::strix_header(cap)
        || matches!(
            cap.kind.as_str(),
            "cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target" | "firmware"
        ) && !cap.device.is_empty()
    {
        &cap.device
    } else {
        &cap.kind
    }
}

pub(super) use crate::core::guidance::session_control;

pub(super) fn control_status(cap: &Capability, access: Access) -> SharedString {
    match access {
        Access::Blocked(Reason::Restart) => "pending_reboot".into(),
        _ if cap.status != Status::Available || !Control::supports(&cap.kind) => {
            raw(&json!(cap.status)).into()
        }
        Access::Command if cap.condition == safety::ROG_UNCONFIRMED => "compatibility".into(),
        Access::Writable | Access::Command => "available".into(),
        Access::ReadOnly | Access::Blocked(Reason::Authorize | Reason::StartService) => {
            "read_only".into()
        }
        Access::Blocked(Reason::Unverified) => "unverified".into(),
        Access::Blocked(_) => "blocked".into(),
    }
}

// A press can span a poll. Reuse buttons for updated readings only when
// they still submit exactly the same commands in the same order.
fn refresh_choices(previous: ModelRc<Choice>, choices: Vec<Choice>) -> ModelRc<Choice> {
    if previous
        .iter()
        .map(|c| c.token)
        .eq(choices.iter().map(|c| c.token.clone()))
    {
        refresh(previous, choices)
    } else {
        model(choices)
    }
}

fn graphics(s: &Snapshot, previous: ModelRc<Choice>, can_elevate: bool) -> GraphicsState {
    let find = |kind: &str| s.capabilities.iter().find(|c| c.kind == kind);
    let Some(cap) = find("gpu_switch")
        .filter(|c| c.status != Status::Unsupported)
        .or_else(|| find("gpu_pending"))
    else {
        return GraphicsState::default();
    };
    let mode = |kind: &str| {
        find(kind)
            .and_then(|c| c.current.as_str())
            .unwrap_or_default()
    };
    let reported = mode("gpu_switch");
    let current = match reported {
        "hybrid" | "eco" | "discrete" => reported,
        _ => "unknown",
    };
    let pending = find("gpu_pending");
    let reboot = pending.is_some_and(|c| c.reboot);
    let policy = match (mode("gpu_policy"), reported) {
        ("", "hybrid" | "eco" | "discrete") => "manual",
        ("", "auto") => "auto",
        (policy, _) => policy,
    };
    let thinkpad = safety::thinkpad_graphics(cap);
    let access = channel_access(s, cap, can_elevate);
    let authorize = access == Access::Blocked(Reason::Authorize);
    let service_needed = access == Access::Blocked(Reason::StartService);
    let policy_reason = find("gpu_policy")
        .map(|c| c.condition.as_str())
        .unwrap_or_default();
    let mut choices = Vec::new();
    if access == Access::Writable && cap.kind == "gpu_switch" {
        choices = controls(s, cap);
        // Firmware and mock providers enumerate modes in different orders.
        choices.sort_by_key(|c| match c.label.as_str() {
            "eco" => 0,
            "hybrid" => 1,
            "discrete" => 2,
            _ => 3,
        });
        for choice in &mut choices {
            // Selecting the active physical mode explicitly exits Optimized.
            if policy == "auto" {
                choice.selected = choice.label == "auto";
            }
        }
        // A selected mode by itself is a reading, not a switch.
        if choices.iter().all(|c| c.selected) {
            choices.clear();
        }
    }
    let status = if pending.is_some() && !reboot {
        "unverified".into()
    } else if access == Access::Writable && choices.is_empty() {
        "blocked".into()
    } else {
        control_status(cap, access)
    };
    let hint = if reboot {
        "gpu_restart"
    } else if pending.is_some() {
        "gpu_verify"
    } else if cap.status != Status::Available {
        ""
    } else if let Access::Blocked(reason) = access {
        match reason {
            Reason::Unverified => "gpu_not_verified",
            Reason::Power => "gpu_power",
            Reason::ConnectAc => "gpu_connect_ac",
            _ => "",
        }
    } else if access == Access::ReadOnly {
        ""
    } else if !s.simulated && s.ac_connected.is_none() {
        "gpu_power"
    } else if choices.is_empty() {
        if cap.condition.is_empty() {
            "gpu_no_modes"
        } else {
            ""
        }
    } else if thinkpad {
        "thinkpad_gpu"
    } else if s.simulated {
        ""
    } else if matches!(current, "eco" | "discrete") && cap.choices.iter().any(|v| v == "discrete") {
        "gpu_via_standard"
    } else if cap.choices.iter().any(|v| v == "discrete") {
        "gpu_ac"
    } else {
        ""
    };
    GraphicsState {
        shortcut: HomeItem::default(),
        authorize,
        service_needed,
        thinkpad,
        offers_discrete: choices.iter().any(|c| c.label == "discrete"),
        current: current.into(),
        policy: policy.into(),
        pending: mode("gpu_pending").into(),
        hint: hint.into(),
        status,
        condition: if let Some(pending) = pending.filter(|p| !p.reboot) {
            pending.condition.as_str().into()
        } else if !policy_reason.is_empty() {
            policy_reason.into()
        } else if pending.is_none() && (cap.status != Status::Available || choices.is_empty()) {
            cap.condition.as_str().into()
        } else {
            SharedString::default()
        },
        choices: refresh_choices(previous, choices),
    }
}

fn navigation(s: &Snapshot, shortcuts: bool) -> Vec<&'static str> {
    let mut list = vec!["monitoring"];
    let local = s.service == "local";
    let has = |page| {
        s.capabilities
            .iter()
            .any(|cap| cap.status != Status::Unsupported && capability_page(&cap.kind) == page)
    };
    for (page, present) in [
        (
            "board",
            !s.motherboard.model.is_empty() || !s.controllers.is_empty(),
        ),
        ("performance", !s.cpu.model.is_empty()),
        ("gpu", !s.gpu.is_empty()),
        (
            "cooling",
            s.sensors
                .iter()
                .any(|v| matches!(v.kind.as_str(), "fan" | "pump")),
        ),
        ("battery", !s.batteries.is_empty()),
        ("light", false),
        ("input", false),
        ("display", false),
        (
            "profiles",
            !local && (!s.profiles.is_empty() || s.capabilities.iter().any(|c| c.writable)),
        ),
        ("automation", !local),
        ("alerts", !local || !s.alerts.is_empty()),
        ("firmware", !s.motherboard.bios.is_empty()),
    ] {
        if present || has(page) {
            list.push(page);
        }
    }
    list.extend(["share", "diagnostics"]);
    if shortcuts {
        list.push("shortcuts");
    }
    list.push("settings");
    list
}

fn usage(s: &Snapshot) -> Vec<Metric> {
    let valid = |p: &f64| (0.0..=100.0).contains(p);
    let gpu = s
        .gpu
        .iter()
        .filter(|g| g.state == "active")
        .find_map(|g| g.utilization_percent.filter(valid));
    [
        ("CPU", s.cpu.utilization_percent.filter(valid)),
        ("GPU", gpu),
        ("memory", s.memory.utilization_percent.filter(valid)),
    ]
    .into_iter()
    .filter_map(|(title, percent)| {
        Some(Metric {
            title: title.into(),
            percent: percent? as f32,
            value: value(percent, "%").into(),
            ..Default::default()
        })
    })
    .collect()
}

#[test]
fn monitoring_ignores_invalid_percentages_and_inactive_adapters() {
    let (mut state, _) = super::fixture::sample().unwrap();
    state.capabilities.clear();
    state.memory.utilization_percent = Some(103.);
    state.gpu[0].state = "suspended".into();
    let metrics = usage(&state);
    assert_eq!(metrics.len(), 1);
    assert_eq!(metrics[0].title, "CPU");
    assert_eq!(metrics[0].percent, 12.5);

    super::fixture::add_graphics(&mut state);
    state.gpu[0].state = "active".into();
    state.gpu[0].utilization_percent = Some(f64::NAN);
    state.gpu[1].utilization_percent = Some(0.);
    assert_eq!(usage(&state)[1].value, "0%");
}

fn lighting(entry: Row) -> LightState {
    let tone = super::editor::decode_color(&entry.value);
    LightState {
        data: entry,
        known: tone.is_some(),
        tone: tone.unwrap_or_default(),
    }
}

fn instruments(ui: &Flyout, s: &Snapshot, page: &str) -> Vec<Metric> {
    let title = |key: &str| ui.global::<Words>().invoke_title(key.into());
    let chip = |icon: &str, model: &str, usage: Option<f64>, metrics: Vec<String>| Metric {
        icon: icon.into(),
        title: model.into(),
        value: value(usage, "").into(),
        unit: if usage.is_some() { "%" } else { "" }.into(),
        percent: usage.unwrap_or(-1.) as f32,
        hint: metrics
            .into_iter()
            .filter(|m| !m.is_empty() && m != "—")
            .collect::<Vec<_>>()
            .join("    ·    ")
            .into(),
    };
    match page {
        "monitoring" => usage(s),
        "cooling" => s
            .sensors
            .iter()
            .filter(|r| {
                matches!(r.kind.as_str(), "fan" | "pump")
                    && r.status == "valid"
                    && r.value.is_some()
            })
            .map(|r| {
                let pwm = s
                    .capabilities
                    .iter()
                    .find(|c| {
                        c.source == "nct6775"
                            && c.device == r.device
                            && matches!(c.kind.as_str(), "fan_pwm" | "pump_pwm")
                    })
                    .and_then(|c| c.current.as_u64())
                    .filter(|n| *n <= 255);
                let name = if r.device != "motherboard" && crate::core::strix(s) {
                    title(&r.device)
                } else {
                    title(&r.name)
                };
                Metric {
                    title: name,
                    icon: r.kind.as_str().into(),
                    value: reading(r.value, "RPM").into(),
                    unit: "RPM".into(),
                    hint: pwm
                        .map_or_else(|| r.source.clone(), |n| format!("PWM  {n} / 255"))
                        .into(),
                    percent: pwm.map_or(-1., |n| n as f32 * 100. / 255.),
                }
            })
            .collect(),
        "performance" => {
            let c = &s.cpu;
            vec![chip(
                "cpu",
                if c.model.is_empty() { "CPU" } else { &c.model },
                c.utilization_percent,
                vec![
                    value(c.temperature_celsius, "°C"),
                    value(c.frequency_mhz, " MHz"),
                    value(c.power_watts, " W"),
                ],
            )]
        }
        "gpu" => s
            .gpu
            .iter()
            .map(|g| {
                chip(
                    "gpu",
                    &format!("{} {}", g.vendor, g.model),
                    g.utilization_percent,
                    vec![
                        // A started Windows driver does not report GPU power.
                        // Keep it distinct from the firmware mode above.
                        if g.state.is_empty() || g.state == "unknown" {
                            String::new()
                        } else {
                            title(&g.state).to_string()
                        },
                        value(g.temperature_celsius, "°C"),
                        value(g.power_watts, " W"),
                        g.driver.clone(),
                    ],
                )
            })
            .collect(),
        _ => vec![],
    }
}

fn rows(ui: &Flyout, s: &Snapshot, page: &str, selected: &mut Vec<Row>) -> (Vec<Row>, bool) {
    let target = ui.get_target();
    let title = |key: &str| ui.global::<Words>().invoke_title(key.into()).to_string();
    let mut result = Vec::new();
    let local = s.service == "local";
    let board = &s.motherboard;
    let board_row = || {
        row(
            "board",
            &format!("{}   {}", board.vendor, board.revision),
            &board.model,
        )
    };
    match page {
        "automation" => result.extend(automation::rows(s, &title)),
        "alerts" => {
            let mut r = row("alerts", "", &s.alerts.len().to_string());
            if !local {
                r.choices = [choice("test", Action::AlertTest, false)].into();
            }
            result.push(r);
            result.extend(s.alerts.iter().map(|a| row(&alert_text(ui, s, a), "", "")));
            result.extend(
                s.alert_history
                    .iter()
                    .rev()
                    .map(|a| row(&alert_text(ui, s, a), "", "history")),
            );
        }
        "diagnostics" => {
            result.push(row(
                "service",
                concat!("Owls ", env!("CARGO_PKG_VERSION")),
                &s.service,
            ));
            result.push(row("operating_system", &s.device.kernel, &s.device.os));
            if let Some(ac) = s.ac_connected {
                result.push(row("power", "", if ac { "ac" } else { "battery" }));
            }
            if let Some(name) = &s.profile {
                result.push(Row {
                    literal_value: !crate::core::profile::BUILTINS.contains(&name.as_str()),
                    ..row("profile", "", name)
                });
            }
            result.push(row("CPU", "", &s.cpu.model));
            let mem = &s.memory;
            let gib = |v: u64| v as f64 / 1_073_741_824.;
            let capacity = match (mem.total_bytes, mem.available_bytes) {
                (Some(t), Some(a)) if a <= t => format!("{:.1} / {:.1} GiB", gib(t - a), gib(t)),
                (Some(t), _) => format!("{:.1} GiB", gib(t)),
                _ => String::new(),
            };
            result.push(row(
                "memory",
                &capacity,
                &value(mem.utilization_percent, "%"),
            ));
            result.push(board_row());
        }
        _ => (),
    }
    let mut channels = s
        .capabilities
        .iter()
        .filter(|cap| page == "diagnostics" || channel_page(cap) == Some(page))
        .collect::<Vec<_>>();
    if page == "battery" {
        battery::order(&mut channels, s, &target.device);
    } else if page != "diagnostics" {
        // Put controls before informational readings without reordering a
        // channel just because it became busy or temporarily unavailable.
        channels.sort_by_key(|cap| !Control::supports(&cap.kind));
    }
    let mut needs_permission = false;
    for cap in channels {
        // Labels identify the controls to users. Routing always uses the
        // original device and kind, including when jumping from search.
        let result = if target.kind == cap.kind.as_str() && target.device == cap.device.as_str() {
            &mut *selected
        } else {
            &mut result
        };
        let reason = append_channel(result, ui, s, cap, page);
        needs_permission |= matches!(reason, Some(Reason::Authorize | Reason::StartService));
    }
    if page == "cooling" && !local {
        // Curve previews do not change any fan. Keep them after the
        // controls and let the button grid wrap the names to fit.
        let names: std::collections::BTreeSet<_> = s
            .capabilities
            .iter()
            .filter(|cap| cap.kind == "fan_curve")
            .flat_map(|cap| &cap.choices)
            .filter(|name| *name != "auto")
            .collect();
        if !names.is_empty() {
            let mut curves = row("presets", "", "");
            curves.choices = model(
                names
                    .into_iter()
                    .map(|name| choice(name, Action::CurveShow { name: name.clone() }, false)),
            );
            result.push(curves);
        }
    }
    if page == "firmware" && !board.bios.is_empty() {
        result.push(row("BIOS", "", &board.bios));
    }
    // The GPU switch already offers its own recovery action. Other GPU
    // controls may need access even on machines without a mode switch.
    if needs_permission && page == "gpu" {
        let graphics = ui.get_data().graphics;
        needs_permission = !graphics.authorize && !graphics.service_needed;
    }
    (result, needs_permission)
}

fn channel_detail(ui: &Flyout, s: &Snapshot, cap: &Capability, page: &str) -> String {
    let title = |key: &str| ui.global::<Words>().invoke_title(key.into()).to_string();
    if page == "cooling" && safety::strix_header(cap) {
        title(&cap.condition)
    } else if page != "diagnostics"
        && let Some(range) = power_range(ui, cap)
    {
        range
    } else if page == "light" && safety::aura(cap) {
        let key = if !cap.writable {
            cap.condition.as_str()
        } else if cap.kind == "rgb_color" {
            if super::editor::stored_color(cap) {
                "aura_inactive"
            } else {
                "aura_color"
            }
        } else {
            "aura_effect"
        };
        format!("OpenRGB   ·   {}", title(key))
    } else if page == "diagnostics" {
        [
            device_label(ui, s, &cap.device).as_str(),
            &cap.controller,
            &title(&cap.condition),
            &title(&cap.persistence),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("   ·   ")
    } else {
        let hint = match cap.kind.as_str() {
            "display_refresh_rate" if safety::desktop_refresh(cap) && cap.writable => {
                "refresh_confirm"
            }
            "battery_pause" if cap.status == Status::Available => "pause_tip",
            "trackpoint_scroll" if cap.status == Status::Available => "kwin_persistence",
            "firmware" if cap.writable => "",
            "thermal_profile" if !cap.condition.is_empty() => &cap.condition,
            _ if safety::asus_command(cap) && cap.writable => "",
            _ => &cap.condition,
        };
        let context = if cap.kind == "battery_full" {
            battery::full_detail(ui, s, cap)
        } else {
            title(hint)
        };
        // Keep device identity where it helps distinguish targets. Driver
        // names and transport details belong to the technical list.
        let device = match cap.device.as_str() {
            "system" | "" => String::new(),
            "internal" => title("internal"),
            "keyboard" if cap.kind == "keyboard_backlight" || safety::asus_command(cap) => {
                String::new()
            }
            "keyboard" => title("keyboard"),
            _ if cap.kind == "firmware" => String::new(),
            id => device_label(ui, s, id),
        };
        [device.as_str(), &context]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("   ·   ")
    }
}

pub(super) fn channel_value(ui: &Flyout, cap: &Capability, page: &str) -> String {
    let title = |key: &str| ui.global::<Words>().invoke_title(key.into()).to_string();
    let current = &cap.current;
    if page != "diagnostics" && safety::asus_command(cap) {
        return String::new();
    }
    if page == "light"
        && let Some(label) = backlight_label(cap, current)
    {
        return label.to_owned();
    }
    match (page, cap.kind.as_str(), current) {
        // Keep the driver's raw disable flag in diagnostics.
        ("gpu", "gpu_dgpu_disable", Value::Bool(disabled)) => raw(&json!(!disabled)),
        ("gpu", "gpu_dgpu_power_state", Value::Bool(on)) => {
            if *on { "D0" } else { "D3cold" }.into()
        }
        ("battery", "battery_pause", Value::Bool(paused)) => {
            if *paused { "paused" } else { "auto" }.into()
        }
        (_, "fan_curve_points" | "pump_curve_points", Value::Array(points)) => points
            .iter()
            .filter_map(|point| {
                let t = point.get("temperature_celsius")?.as_u64()?;
                let pwm = point.get("pwm")?.as_u64()?;
                Some(format!("{t}°/{pwm}"))
            })
            .collect::<Vec<_>>()
            .join("  "),
        (_, "firmware", Value::Object(_)) => {
            let value = title(&raw(&current["current"]));
            if let Some(next) = current["pending"].as_str() {
                format!("{value} → {}", title(next))
            } else {
                value
            }
        }
        (_, _, Value::Number(_)) if !cap.unit.is_empty() => {
            let space = if cap.unit == "%" { "" } else { " " };
            format!("{current}{space}{}", title(&cap.unit))
        }
        // Providers may omit a unit when it is implicit in the control.
        _ if windows_power_plan(cap) => control_label(cap, current),
        _ => control_text(&cap.kind, current),
    }
}

fn append_channel(
    result: &mut Vec<Row>,
    ui: &Flyout,
    s: &Snapshot,
    cap: &Capability,
    page: &str,
) -> Option<Reason> {
    let title = |key: &str| ui.global::<Words>().invoke_title(key.into()).to_string();
    let detail = channel_detail(ui, s, cap, page);
    let v = channel_value(ui, cap, page);
    let mut entry = row(
        // Some battery capability IDs embed a private driver generation.
        if page == "diagnostics"
            && !cap.id.is_empty()
            && !cap.kind.starts_with("battery_")
            && !cap.id.starts_with("windows.boost.scheme-")
        {
            &cap.id
        } else {
            channel_title(cap)
        },
        &detail,
        &v,
    );
    entry.literal_value = named_plan(cap, &cap.current)
        || cap.kind == "fan_curve" && cap.verified && custom_curve(&v);
    if page == "diagnostics" {
        entry.status = raw(&json!(cap.status)).into();
        result.push(entry);
        return None;
    }
    entry.shortcut = shortcuts::for_channel(ui, cap);
    // Resolve input aliases before evaluating access, including Windows
    // desktop controls and pending BIOS changes.
    let cap = if page == "input"
        && cap.controller == "Lenovo BIOS WMI"
        && matches!(cap.device.as_str(), "TrackPoint" | "TouchPad")
        && let Some(bios) = s.capabilities.iter().find(|entry| {
            entry.kind == "firmware"
                && entry.device == cap.device
                && entry.controller == cap.controller
                && (entry.writable || (ui.get_can_elevate_controls() && entry.choices.len() > 1))
        }) {
        entry.detail = title("input_bios_tip").into();
        bios
    } else {
        cap
    };
    let access = channel_access(s, cap, ui.get_can_elevate_controls());
    entry.status = control_status(cap, access);
    if let Access::Blocked(reason) = access
        && Control::supports(&cap.kind)
        && (cap.condition.is_empty()
            || cap.status == Status::Available
            || matches!(reason, Reason::Authorize | Reason::StartService))
    {
        let advice = title(reason.message());
        if !entry.detail.contains(&advice) {
            if !entry.detail.is_empty() {
                entry.detail.push_str("\n");
            }
            entry.detail.push_str(&advice);
        }
    }
    if matches!(access, Access::Writable | Access::Command) {
        // Keep accessible names distinct and stable when a second pack or
        // display is attached. Fan headers already use the device as title.
        if !matches!(cap.device.as_str(), "" | "system") && entry.name != cap.device.as_str() {
            entry.action_device = device_key(Some(s), &cap.device).as_ref().into();
        }
        let mut buttons = controls(s, cap);
        if let Some(notice) = panel_notice(s, cap, &mut buttons) {
            if !entry.detail.is_empty() {
                entry.detail.push_str("\n");
            }
            entry.detail.push_str(&title(notice));
        }
        let extra_rates = cap.kind == "display_refresh_rate" && buttons.len() > 5;
        if extra_rates {
            // Preserve both endpoints and the active rate even on a crowded panel.
            let max = buttons.len() - 1;
            let mut indices = [0, max / 3, 2 * max / 3, max];
            if let Some(active) = buttons.iter().position(|c| c.selected)
                && !indices.contains(&active)
            {
                indices[if active <= max / 2 { 1 } else { 2 }] = active;
            }
            buttons = indices.map(|i| buttons[i].clone()).into();
        }
        entry.has_preset = buttons.iter().any(|button| button.selected);
        if !matches!(
            cap.kind.as_str(),
            "battery_full" | "battery_pause" | "fan_curve" | "pump_mode" | "gpu_switch"
        ) {
            entry.selector = capability_page(&cap.kind).into();
        }
        if extra_rates || needs_editor(s, cap, buttons.len()) {
            let change = channel_change(cap, Value::Null);
            buttons.push(choice("custom", Action::Set { change }, false));
        }
        // Enabled controls already communicate availability. Keep other
        // states, including compatibility warnings, beside the controls.
        if entry.status == "available" && !buttons.is_empty() {
            entry.status = SharedString::default();
        }
        entry.choices = model(buttons);
    }
    result.push(entry);
    access.reason()
}

pub fn curve(ui: &Flyout, toml: &str) {
    use std::fmt::Write;
    ui.set_curve("".into());
    let Ok(curve) = toml::from_str::<Curve>(toml) else {
        return;
    };
    if curve.demand(Some(50.), None, 0.).is_none()
        || curve.points.iter().any(|(x, _)| !(0.0..=100.0).contains(x))
    {
        return;
    }
    let mut path = String::new();
    let mut points = Vec::new();
    for (x, y) in curve.points {
        let op = if points.is_empty() { 'M' } else { 'L' };
        let _ = write!(path, "{op}{x:.2} {:.2}", 100. - y);
        points.push(CurvePoint {
            temperature: x as f32,
            demand: y as f32,
        });
    }
    ui.set_curve(path.into());
    ui.set_points(model(points));
}

fn refresh_rows(previous: ModelRc<Row>, mut next: Vec<Row>) -> ModelRc<Row> {
    for (old, entry) in previous.iter().zip(&mut next) {
        if old.choices.iter().eq(entry.choices.iter()) {
            entry.choices = old.choices;
        }
    }
    refresh(previous, next)
}

fn refresh_readings(previous: ModelRc<Reading>, mut next: Vec<Reading>) -> ModelRc<Reading> {
    // Slint keeps focus on a repeater index. Preserve sensor positions when
    // providers enumerate them differently, and rebuild on a real replacement.
    if previous.row_count() > 0 && !next.is_empty() {
        let order: std::collections::HashMap<_, _> = previous
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id, i))
            .collect();
        let position = |r: &Reading| order.get(&r.id).copied().unwrap_or(usize::MAX);
        next.sort_by_key(position);
        if next.iter().enumerate().any(|(i, r)| position(r) != i) {
            return model(next);
        }
    }
    refresh(previous, next)
}

pub(super) fn clear_details(ui: &Flyout) {
    ui.set_rows(Default::default());
    ui.set_profile_page(Default::default());
    ui.set_selected_rows(Default::default());
    ui.set_needs_permission(false);
    ui.set_readings(Default::default());
    ui.set_board(Default::default());
    ui.set_instruments(Default::default());
    ui.set_packs(Default::default());
    ui.set_lights(Default::default());
    ui.set_graph(Default::default());
    ui.set_missing_target(false);
}

pub fn render(ui: &Flyout, s: &Snapshot, page: &str, history: &History, minutes: u64) {
    let was_online = ui.get_online();
    render_flyout(ui, s);
    let nav = navigation(
        s,
        ui.get_home_items().row_count() > 0 || ui.get_home_order().row_count() > 0,
    );
    // A disappearing device must not send the user home and erase the back
    // stack. Retain its location, but discard actions from the last sample.
    let unavailable = !nav.contains(&page)
        && !matches!(page, "overview" | "all" | "shortcuts" | "updates" | "about");
    if unavailable
        && !ui.get_page_unavailable()
        && ui.get_resume_offset() <= 0.
        && ui.get_page() == page
        && was_online
    {
        ui.set_resume_offset(ui.get_scroll_offset());
    }
    ui.set_page_unavailable(unavailable);
    super::receipt::destinations(ui, s, &nav);
    ui.set_page(page.into());
    super::directory::render(ui, Some((s, &nav)));
    if page == "diagnostics" {
        diagnostics::render(ui, s, &nav);
    }
    diagnostics::entry_points(ui, s, &nav);
    ui.set_device(
        format!(
            "{} {}    ·    {}",
            s.device.vendor,
            quick_device(s),
            s.device.os
        )
        .into(),
    );
    ui.set_connecting(false);
    ui.set_timestamp(
        local_time(s.timestamp)
            .map(|time| time.format("%H:%M:%S").to_string().into())
            .unwrap_or_default(),
    );
    if unavailable {
        clear_details(ui);
        ui.set_missing_target(!ui.get_target().kind.is_empty());
        return;
    }
    if page == "board" {
        let board = &s.motherboard;
        ui.set_board(BoardState {
            vendor: board.vendor.as_str().into(),
            model: board.model.as_str().into(),
            bios: board.bios.as_str().into(),
            revision: board.revision.as_str().into(),
            controllers: s.controllers.join("    ·    ").into(),
        });
    }
    if page == "monitoring" {
        ui.set_minutes(minutes as i32);
        ui.set_graph(history.graph(s, minutes));
    }
    ui.set_instruments(refresh(ui.get_instruments(), instruments(ui, s, page)));
    ui.set_packs(refresh(
        ui.get_packs(),
        if page == "battery" {
            battery::packs(ui, s)
        } else {
            vec![]
        },
    ));
    let mut selected = Vec::new();
    let previous = ui.get_rows();
    let (mut next, needs_permission) = if matches!(
        page,
        "overview"
            | "all"
            | "settings"
            | "updates"
            | "about"
            | "shortcuts"
            | "profiles"
            | "share"
            | "monitoring"
    ) {
        (Vec::new(), false)
    } else {
        rows(ui, s, page, &mut selected)
    };
    ui.set_needs_permission(needs_permission);
    let target = ui.get_target();
    let catalog = if page == "profiles" {
        super::profiles::page(ui, s, &target.device)
    } else {
        Default::default()
    };
    let located = match target.kind.as_str() {
        "profile" => catalog.items.iter().any(|item| item.targeted),
        "rule" => {
            if let Some(index) = next
                .iter()
                .position(|r| r.literal_name && r.name == target.device)
            {
                selected.push(next.remove(index));
            }
            !selected.is_empty()
        }
        _ => !selected.is_empty(),
    };
    ui.set_profile_page(catalog);
    ui.set_target_label(if matches!(target.kind.as_str(), "profile" | "rule") {
        target.device.clone()
    } else {
        device_label(ui, s, &target.device).into()
    });
    ui.set_missing_target(!target.kind.is_empty() && target_page(&target.kind) == page && !located);
    if target.kind == "rgb_color" && page == "light" {
        next.splice(..0, selected.drain(..));
    }
    ui.set_selected_rows(refresh_rows(ui.get_selected_rows(), selected));
    let mut lights = Vec::new();
    if page == "light" {
        for entry in next.extract_if(.., |row| row.name == "rgb_color") {
            lights.push(lighting(entry));
        }
        for (old, entry) in ui.get_lights().iter().zip(&mut lights) {
            if old.data.choices.iter().eq(entry.data.choices.iter()) {
                entry.data.choices = old.data.choices;
            }
        }
    }
    ui.set_lights(refresh(ui.get_lights(), lights));
    ui.set_rows(refresh_rows(previous, next));
    let strix = crate::core::strix(s);
    ui.set_readings(refresh_readings(
        ui.get_readings(),
        s.sensors
            .iter()
            .filter(|x| match page {
                "monitoring" => true,
                "performance" => x.device == "cpu",
                "gpu" => s.gpu.iter().any(|g| g.id == x.device),
                "cooling" => matches!(x.kind.as_str(), "fan" | "pump" | "temperature" | "duty"),
                "battery" => s.batteries.iter().any(|b| b.id == x.device),
                "board" if strix => {
                    x.device == "motherboard" || matches!(x.kind.as_str(), "fan" | "pump" | "duty")
                }
                "board" => matches!(x.kind.as_str(), "voltage" | "temperature" | "fan" | "pump"),
                _ => false,
            })
            .map(|x| Reading {
                id: x.id.as_str().into(),
                name: if strix
                    && matches!(x.kind.as_str(), "pump" | "fan")
                    && x.device != "motherboard"
                {
                    ui.global::<Words>().invoke_title(x.device.as_str().into())
                } else {
                    sensor_name(s, x)
                },
                detail: if x.status == "cached" {
                    format!(
                        "{}   ·   {}",
                        ui.global::<Words>().invoke_title("cached".into()),
                        x.source
                    )
                    .into()
                } else {
                    format!("{}   ·   {}", device_label(ui, s, &x.device), x.source).into()
                },
                low: reading(x.min, &x.unit).into(),
                high: reading(x.max, &x.unit).into(),
                average: reading(x.average, &x.unit).into(),
                value: if matches!(x.status.as_str(), "valid" | "cached") {
                    value(x.value, if x.unit == "RPM" { " RPM" } else { &x.unit })
                } else {
                    x.status.clone()
                }
                .into(),
                selected: history.selected(&x.id),
            })
            .collect(),
    ));
}

fn quick_device(s: &Snapshot) -> SharedString {
    let board = s.motherboard.model.trim();
    let name = if crate::core::strix(s) {
        board.split(" GAMING").next().unwrap_or(board)
    } else {
        match s.device.model.trim() {
            "" | "System Product Name" if !board.is_empty() => board,
            "" | "System Product Name" => s.device.vendor.trim(),
            model => model.strip_prefix("ASUS ").unwrap_or(model),
        }
    };
    // The header has its own simulation badge. Leave the full hardware name
    // available to the tooltip even when the text is elided.
    if s.simulated
        && let Some((model, _)) = name.split_once(" • ")
    {
        return model.into();
    }
    name.replace('_', " ").into()
}

fn needs_editor(s: &Snapshot, cap: &Capability, presets: usize) -> bool {
    match cap.kind.as_str() {
        "battery_charge_threshold" | "rgb_color" => true,
        "display_brightness" => display_levels(s, cap).len() > presets,
        "battery_charge_limit" if safety::asus_command(cap) => false,
        "battery_charge_limit" | "trackpoint_speed" | "trackpoint_sensitivity" => {
            // Charge constraints and narrow ranges can exclude every preset.
            editor_levels(s, cap).map_or_else(
                || level_count(cap).is_some(),
                |levels| levels.len() > presets,
            )
        }
        "keyboard_backlight" | "cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target" => {
            // The minimum is always one of these presets. If even that failed
            // validation, don't offer a picker (e.g. an AC-only power rail).
            presets > 0 && level_count(cap).is_some_and(|count| count > presets as u64)
        }
        _ => false,
    }
}

fn level_count(cap: &Capability) -> Option<u64> {
    let (low, high, step) = (cap.min?, cap.max?, cap.step?);
    if low > high || step <= 0 {
        return None;
    }
    (high.abs_diff(low) / step as u64).checked_add(1)
}

// Keep sparse display modes intact. For bounded integer controls, also exclude
// levels which violate device-specific constraints (such as the charge start).
pub(super) fn editor_levels(s: &Snapshot, cap: &Capability) -> Option<Vec<i64>> {
    match cap.kind.as_str() {
        "display_refresh_rate" | "display_brightness" => {
            return Some(display_levels(s, cap).into_iter().map(i64::from).collect());
        }
        "rgb_color" | "battery_charge_threshold" => return None,
        _ => (),
    }
    let count = level_count(cap)?;
    // Unusually wide ranges retain the exact, validated integer input. Never
    // allocate proportional to an unchecked maximum returned by a driver.
    if count > 1024 {
        return None;
    }
    let mut change = channel_change(cap, Value::Null);
    let (low, step) = (cap.min?, cap.step?);
    Some(
        std::iter::successors(Some(low), |n| n.checked_add(step))
            .take(count as usize)
            .filter(|&value| {
                change.value = value.into();
                safety::validate(s, &change).is_ok()
            })
            .collect(),
    )
}

// Sliders, shortcuts and the value picker must agree on the advertised levels.
fn display_levels(s: &Snapshot, cap: &Capability) -> Vec<u32> {
    let mut levels: Vec<u32> = cap
        .choices
        .iter()
        .filter_map(|s| s.parse().ok())
        .filter(|n| *n > 0)
        .collect();
    levels.sort_unstable();
    levels.dedup();
    let mut change = channel_change(cap, Value::Null);
    levels.retain(|&level| {
        change.value = level.into();
        safety::validate(s, &change).is_ok()
    });
    levels
}
