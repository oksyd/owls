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

use super::{
    BatteryState, BoardState, Choice, CurvePoint, Flyout, GraphicsState, Group, HomeItem,
    LightState, Metric, QuickState, Reading, Row, Tray, Words, history::History,
};

#[path = "automation.rs"]
pub(super) mod automation;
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
    super::editor::bind_colors(&ui);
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

pub fn model<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items.into_iter().collect::<Vec<_>>()))
}

// Rebuilding every repeater on each poll loses keyboard focus and can interrupt
// button clicks. In a stable topology, only notify Slint of changed readings.
fn refresh<T: Clone + PartialEq + 'static>(previous: ModelRc<T>, next: Vec<T>) -> ModelRc<T> {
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

pub(super) fn time(timestamp: u64) -> String {
    let seconds = timestamp / 1_000;
    format!(
        "{:02}:{:02}:{:02} UTC",
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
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
        "battery_charge_limit" | "display_brightness" if value.is_number() => format!("{value}%"),
        "battery_charge_threshold" if value.as_array().is_some_and(|v| v.len() == 2) => {
            format!("{} – {}%", value[0], value[1])
        }
        "display_refresh_rate" if value.is_number() => format!("{value} Hz"),
        _ => raw(value),
    }
}

pub(super) fn control_value(ui: &Flyout, kind: &str, value: &Value) -> SharedString {
    let text = control_text(kind, value);
    if kind == "fan_curve" && custom_curve(&text) {
        text.into()
    } else {
        ui.global::<Words>().invoke_title(text.into())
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

fn choice(label: &str, action: Action, selected: bool) -> Choice {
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
        token: serde_json::to_string(&action).unwrap_or_default().into(),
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
    let mut range = format!("{min}–{max} {}   ·   {} {step}", cap.unit, title("step"));
    if safety::asus_command(cap) {
        range.push_str(&format!("   ·   {}", title("command")));
    }
    Some(range)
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

fn controls(s: &Snapshot, cap: &Capability) -> Vec<Choice> {
    candidates(s, cap)
        .into_iter()
        .filter_map(|value| {
            let change = Change {
                kind: cap.kind.clone(),
                device: Some(cap.device.clone()),
                value,
            };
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
                _ if change.value == true => "enable".into(),
                _ if change.value == false => "disable".into(),
                "cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target" => {
                    format!("{} {}", change.value, cap.unit)
                }
                _ => control_text(&cap.kind, &change.value),
            };
            let selected = cap.current == change.value && !super::editor::stored_color(cap);
            Some(choice(&label, Action::Set { change }, selected))
        })
        .collect()
}

pub(super) fn capability_page(kind: &str) -> &str {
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

pub(super) use crate::core::guidance::session_control;

fn control_status(cap: &Capability, access: Access) -> SharedString {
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
        choices: refresh(previous, choices),
    }
}

fn navigation(s: &Snapshot) -> Vec<&'static str> {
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
    list.extend(["share", "diagnostics", "settings"]);
    list
}

fn usage(s: &Snapshot) -> Vec<Metric> {
    let gpu = s
        .gpu
        .iter()
        .filter(|g| g.state == "active")
        .find_map(|g| g.utilization_percent);
    [
        ("cpu", "CPU", s.cpu.utilization_percent),
        ("gpu", "GPU", gpu),
        ("memory", "memory", s.memory.utilization_percent),
    ]
    .into_iter()
    .filter_map(|(icon, title, percent)| {
        let p = percent.filter(|p| (0.0..=100.0).contains(p))?;
        Some(Metric {
            icon: icon.into(),
            title: title.into(),
            percent: p as f32,
            value: reading(Some(p), "%").into(),
            ..Default::default()
        })
    })
    .collect()
}

fn packs(s: &Snapshot) -> Vec<BatteryState> {
    s.batteries
        .iter()
        .map(|b| BatteryState {
            id: b.id.as_str().into(),
            model: b.model.as_str().into(),
            status: b.status.as_str().into(),
            percent: b.percent.filter(|n| n.is_finite()).unwrap_or(-1.) as f32,
            value: value(b.percent, "%").into(),
            health: value(b.health_percent, "%").into(),
            capacity: format!(
                "{} / {}",
                value(b.full_wh, " Wh"),
                value(b.design_wh, " Wh")
            )
            .into(),
            cycles: b
                .cycles
                .map_or_else(|| "—".to_owned(), |n| n.to_string())
                .into(),
        })
        .collect()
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
        ..Default::default()
    };
    match page {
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
                    ..Default::default()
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

fn rows(ui: &Flyout, s: &Snapshot, page: &str, selected: &mut Vec<Row>) -> Vec<Row> {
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
        "profiles" => {
            let mut create = row("new_profile", "", "");
            let mut actions = Vec::new();
            if s.automation.config_revision != 0
                && s.automation.config_error.is_none()
                && super::profiles::can_capture(s)
            {
                actions.push(Choice {
                    label: "capture".into(),
                    token: super::profiles::CAPTURE.into(),
                    ..Default::default()
                });
            }
            if let Some(error) = &s.automation.config_error {
                create.detail = title(error).into();
                create.status = "error".into();
            } else {
                actions.push(choice(
                    "import",
                    Action::ProfileImport {
                        toml: String::new(),
                    },
                    false,
                ));
            }
            create.choices = model(actions);
            result.push(create);
            for name in &s.profiles {
                let mut profile = row(
                    name,
                    "",
                    if s.profile.as_ref() == Some(name) {
                        "active"
                    } else {
                        ""
                    },
                );
                let builtin = crate::core::profile::BUILTINS.contains(&name.as_str());
                let open = if s.automation.config_revision == 0 {
                    "view"
                } else if builtin {
                    "customize"
                } else {
                    "edit"
                };
                let mut actions = vec![
                    choice(open, Action::ProfileShow { name: name.clone() }, false),
                    choice("apply", Action::ProfileApply { name: name.clone() }, false),
                ];
                if !builtin {
                    profile.literal_name = true;
                    actions.push(choice(
                        "delete",
                        Action::ProfileDelete { name: name.clone() },
                        false,
                    ));
                }
                profile.choices = model(actions);
                result.push(profile);
            }
        }
        "automation" => result.extend(automation::rows(s, &title)),
        "alerts" => {
            let mut r = row("alerts", "", &s.alerts.len().to_string());
            if !local {
                r.choices = [choice("test", Action::AlertTest, false)].into();
            }
            result.push(r);
            result.extend(s.alerts.iter().map(|a| row(a, "", "")));
            result.extend(s.alert_history.iter().rev().map(|a| row(a, "", "history")));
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
    if page == "cooling" && !local {
        let mut names = std::collections::BTreeSet::new();
        for cap in s.capabilities.iter().filter(|c| c.kind == "fan_curve") {
            names.extend(cap.choices.iter().filter(|name| *name != "auto"));
        }
        for chunk in names.into_iter().collect::<Vec<_>>().chunks(3) {
            let mut curves = row("presets", "", "");
            curves.choices = model(
                chunk
                    .iter()
                    .copied()
                    .map(|name| choice(name, Action::CurveShow { name: name.clone() }, false)),
            );
            result.push(curves);
        }
    }
    for cap in &s.capabilities {
        // Sensor readings and DRM state already have dedicated rows on these pages.
        if page != "diagnostics"
            && (cap.id.starts_with("monitor.")
                || (page == "light"
                    && safety::aura(cap)
                    && !cap.writable
                    && cap.kind == "rgb_color")
                || (page == "cooling"
                    && cap.source == "nct6775"
                    && matches!(
                        cap.kind.as_str(),
                        "fan_pwm" | "pump_pwm" | "fan_curve_points" | "pump_curve_points"
                    ))
                || cap.kind == "gpu_monitoring"
                || matches!(
                    cap.kind.as_str(),
                    "gpu_switch" | "gpu_policy" | "gpu_pending"
                )
                || cap.status == Status::Unsupported
                || capability_page(&cap.kind) != page)
        {
            continue;
        }
        // Route the entire group (including continuation rows) by the stable
        // device and kind, never by a translated title or list position.
        let result = if target.kind == cap.kind.as_str() && target.device == cap.device.as_str() {
            &mut *selected
        } else {
            &mut result
        };
        append_channel(result, ui, s, cap, page);
    }
    if page == "firmware" && !board.bios.is_empty() {
        result.push(row("BIOS", "", &board.bios));
    }
    result
}

fn channel_detail(ui: &Flyout, cap: &Capability, page: &str) -> String {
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
            cap.device.as_str(),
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
            "battery_full"
                if cap.controller == "Lenovo PM Device" && cap.status == Status::Available =>
            {
                "windows_full_tip"
            }
            "battery_full"
                if cap.controller == "thinkpad_acpi" && cap.status == Status::Available =>
            {
                "charge_ttl"
            }
            "battery_full" if cap.controller == "asus-wmi" && cap.status == Status::Available => {
                "rog_full_tip"
            }
            "display_refresh_rate" if safety::desktop_refresh(cap) && cap.writable => {
                "refresh_confirm"
            }
            "battery_pause" if cap.status == Status::Available => "pause_tip",
            "trackpoint_scroll" if cap.status == Status::Available => "kwin_persistence",
            "firmware" if cap.writable => "",
            "thermal_profile" if !cap.condition.is_empty() => &cap.condition,
            _ if safety::asus_command(cap) && cap.writable => "command",
            _ => &cap.condition,
        };
        let context = title(hint);
        // Keep device identity where it helps distinguish targets. Driver
        // names and transport details belong to the technical list.
        let device = match cap.device.as_str() {
            "system" | "" => String::new(),
            "internal" => title("internal"),
            "keyboard" if cap.kind == "keyboard_backlight" => String::new(),
            "keyboard" => title("keyboard"),
            _ if cap.kind == "firmware" => String::new(),
            _ => cap.device.clone(),
        };
        [device.as_str(), &context]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("   ·   ")
    }
}

fn append_channel(result: &mut Vec<Row>, ui: &Flyout, s: &Snapshot, cap: &Capability, page: &str) {
    let title = |key: &str| ui.global::<Words>().invoke_title(key.into()).to_string();
    let header = page == "cooling" && safety::strix_header(cap);
    let windows_plan = cap.kind == "performance_profile" && cap.controller == "Windows Power API";
    let detail = channel_detail(ui, cap, page);
    // The driver exposes a disable flag. Keep its raw polarity in diagnostics.
    let mut v = match (page, cap.kind.as_str(), cap.current.as_bool()) {
        _ if page != "diagnostics" && safety::asus_command(cap) => String::new(),
        ("gpu", "gpu_dgpu_disable", Some(disabled)) => raw(&json!(!disabled)),
        ("gpu", "gpu_dgpu_power_state", Some(on)) => if on { "D0" } else { "D3cold" }.into(),
        ("battery", "battery_pause", Some(paused)) => {
            if paused {
                "paused".into()
            } else {
                "auto".into()
            }
        }
        _ => raw(&cap.current),
    };
    if matches!(cap.kind.as_str(), "fan_curve_points" | "pump_curve_points")
        && let Some(points) = cap.current.as_array()
    {
        v = points
            .iter()
            .filter_map(|point| {
                let t = point.get("temperature_celsius")?.as_u64()?;
                let pwm = point.get("pwm")?.as_u64()?;
                Some(format!("{t}°/{pwm}"))
            })
            .collect::<Vec<_>>()
            .join("  ");
    } else if cap.kind == "battery_charge_threshold"
        && let Some([start, end]) = cap.current.as_array().map(Vec::as_slice)
    {
        v = format!("{start} – {end}%");
    } else if cap.kind == "firmware" && cap.current.is_object() {
        v = title(&raw(&cap.current["current"]));
        if let Some(next) = cap.current["pending"].as_str() {
            v.push_str(&format!(" → {}", title(next)));
        }
    }
    if cap.current.is_number() && !cap.unit.is_empty() {
        if cap.unit != "%" {
            v.push(' ');
        }
        v.push_str(&title(&cap.unit));
    }
    let mut entry = row(
        if page == "diagnostics" && !cap.id.is_empty() {
            &cap.id
        } else if windows_plan {
            "windows.power_scheme"
        } else if header
            || matches!(
                cap.kind.as_str(),
                "cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target" | "firmware"
            ) && !cap.device.is_empty()
        {
            &cap.device
        } else {
            &cap.kind
        },
        &detail,
        &v,
    );
    entry.literal_value = cap.kind == "fan_curve" && cap.verified && custom_curve(&v);
    if page == "diagnostics" {
        entry.status = raw(&json!(cap.status)).into();
        result.push(entry);
        return;
    }
    // Resolve input aliases before evaluating access, including Windows
    // desktop controls and pending BIOS changes.
    let cap = if page == "input"
        && cap.controller == "Lenovo BIOS WMI"
        && matches!(cap.device.as_str(), "TrackPoint" | "TouchPad")
        && let Some(bios) = s.capabilities.iter().find(|entry| {
            entry.kind == "firmware"
                && entry.device == cap.device
                && entry.controller == cap.controller
                && entry.writable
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
        let mut buttons = controls(s, cap);
        // Each Windows custom scheme has a full GUID. Separate rows
        // keep the identifiers visible without a wide button strip.
        if windows_plan {
            buttons.retain(|button| {
                if !button.label.starts_with("scheme-") {
                    return true;
                }
                if page == "performance" {
                    let mut plan = row(
                        "custom_plan",
                        button.label.as_str(),
                        if button.selected { "active" } else { "" },
                    );
                    if !button.selected {
                        let mut action = button.clone();
                        action.label = "apply".into();
                        plan.choices = model([action]);
                    }
                    result.push(plan);
                }
                false
            });
            if entry.value.starts_with("scheme-") {
                entry.value = "custom_plan".into();
            }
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
            buttons.push(choice(
                "custom",
                Action::Set {
                    change: Change {
                        kind: cap.kind.clone(),
                        device: Some(cap.device.clone()),
                        value: Value::Null,
                    },
                },
                false,
            ));
        }
        if header && buttons.len() > 3 {
            entry.choices = model(buttons.iter().take(3).cloned());
            result.push(entry);
            for group in buttons.chunks(3).skip(1) {
                let mut extra = row(&cap.device, "", "");
                extra.choices = model(group.iter().cloned());
                result.push(extra);
            }
            return;
        }
        entry.choices = model(buttons);
    }
    result.push(entry);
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

pub fn render(ui: &Flyout, s: &Snapshot, page: &str, history: &History, minutes: u64) {
    let nav = navigation(s);
    ui.set_has_profiles(nav.contains(&"profiles"));
    let page = if !ui.get_editor().is_empty()
        || (!ui.get_target().kind.is_empty() && page == capability_page(&ui.get_target().kind))
        || nav.contains(&page)
        || matches!(page, "overview" | "all" | "shortcuts" | "updates" | "about")
    {
        page
    } else {
        "overview"
    };
    let pages = ui.get_pages();
    if pages.row_count() != nav.len() || pages.iter().zip(&nav).any(|(old, new)| old != *new) {
        ui.set_sections(model(super::directory::sections(&nav)));
        ui.set_pages(model(nav.into_iter().map(SharedString::from)));
    }
    ui.set_page(page.into());
    ui.set_device(
        format!(
            "{} {}    ·    {}",
            s.device.vendor,
            quick_device(s),
            s.device.os
        )
        .into(),
    );
    render_flyout(ui, s);
    ui.set_connecting(false);
    ui.set_timestamp(time(s.timestamp).into());
    if page == "diagnostics" {
        diagnostics::render(ui, s);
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
        if page == "battery" { packs(s) } else { vec![] },
    ));
    let mut selected = Vec::new();
    let previous = ui.get_rows();
    let mut next = if matches!(
        page,
        "overview"
            | "all"
            | "settings"
            | "updates"
            | "about"
            | "shortcuts"
            | "share"
            | "monitoring"
    ) {
        Vec::new()
    } else {
        rows(ui, s, page, &mut selected)
    };
    let target = ui.get_target();
    ui.set_missing_target(
        !target.kind.is_empty() && capability_page(&target.kind) == page && selected.is_empty(),
    );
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
    ui.set_readings(refresh(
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
                    x.name.as_str().into()
                },
                detail: if x.status == "cached" {
                    format!(
                        "{}   ·   {}",
                        ui.global::<Words>().invoke_title("cached".into()),
                        x.source
                    )
                    .into()
                } else {
                    format!("{}   ·   {}", x.device, x.source).into()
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
    let mut change = Change {
        kind: cap.kind.clone(),
        device: Some(cap.device.clone()),
        value: Value::Null,
    };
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
    let mut change = Change {
        kind: cap.kind.clone(),
        device: Some(cap.device.clone()),
        value: Value::Null,
    };
    levels.retain(|&level| {
        change.value = level.into();
        safety::validate(s, &change).is_ok()
    });
    levels
}
