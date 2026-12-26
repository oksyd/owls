//! Build the panel and native menu from the same hardware snapshot.
use crate::core::{Action, Capability, Change, Sensor, Snapshot, Status, cooling::Curve, safety};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::{
    BatteryState, BoardState, Choice, CurvePoint, Flyout, GraphicsState, Group, LightState, Metric,
    QuickState, Reading, Row, Tray, Words, history::History,
};

pub fn new_flyout() -> Result<Flyout, slint::PlatformError> {
    let ui = Flyout::new()?;
    super::fonts::install_han_fallbacks(&mut slint::fontique_012::shared_collection());
    if cfg!(windows) {
        ui.set_numerals("Consolas".into());
    }
    ui.global::<Words>().on_localize(localize);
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

fn time(timestamp: u64) -> String {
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

fn controls(s: &Snapshot, cap: &Capability) -> Vec<Choice> {
    if !cap.writable || !cap.verified || cap.status != Status::Available {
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
            let levels: Vec<u32> = cap.choices.iter().filter_map(|v| v.parse().ok()).collect();
            [25, 50, 75, 100]
                .into_iter()
                .filter_map(|target| levels.iter().min_by_key(|v| v.abs_diff(target)).copied())
                .map(Value::from)
                .collect()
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
        "display_refresh_rate" | "display_mini_led" => cap
            .choices
            .iter()
            .filter_map(|n| n.parse::<u32>().ok().map(Value::from))
            .collect(),
        _ => cap.choices.iter().map(|c| json!(c)).collect(),
    };
    if cap.kind == "display_refresh_rate" {
        values.sort_unstable_by_key(Value::as_u64);
    }
    values.dedup();
    values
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
                "battery_charge_limit" | "display_brightness" => format!("{}%", change.value),
                "battery_charge_threshold" => format!("{} – {}%", change.value[0], change.value[1]),
                "cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target" => {
                    format!("{} {}", change.value, cap.unit)
                }
                "display_refresh_rate" => format!("{} Hz", change.value),
                _ => raw(&change.value),
            };
            let selected = cap.current == change.value
                && !(safety::aura(cap) && cap.condition.starts_with("Stored Static"));
            Some(choice(&label, Action::Set { change }, selected))
        })
        .collect()
}

fn capability_page(kind: &str) -> &str {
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

fn session_control(cap: &Capability) -> bool {
    (cap.kind == "trackpoint_scroll" && cap.controller == "KWin")
        || safety::desktop_refresh(cap)
        || safety::aura(cap)
}

fn control_status(cap: &Capability, local: bool) -> SharedString {
    if local && !session_control(cap) && cap.status == Status::Available {
        "read_only".into()
    } else if cap.reboot && !cap.current["pending"].is_null() {
        "pending_reboot".into()
    } else {
        raw(&json!(cap.status)).into()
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
    let current = mode("gpu_switch");
    let pending = find("gpu_pending");
    let reboot = pending.is_some_and(|c| c.reboot);
    let policy = match (mode("gpu_policy"), current) {
        ("", "hybrid" | "eco" | "discrete") => "manual",
        ("", "auto") => "auto",
        (policy, _) => policy,
    };
    let rog = !s.simulated && safety::rog_graphics(cap);
    let local = s.service == "local" && !rog && !s.desktop_controls;
    let policy_reason = find("gpu_policy")
        .map(|c| c.condition.as_str())
        .unwrap_or_default();
    let mut choices = Vec::new();
    if pending.is_none() && !local && cap.kind == "gpu_switch" {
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
    }
    let thinkpad = safety::thinkpad_graphics(cap);
    let hint = if reboot {
        "gpu_restart"
    } else if pending.is_some() {
        "gpu_verify"
    } else if local || cap.status != Status::Available {
        ""
    } else if thinkpad {
        "thinkpad_gpu"
    } else if s.simulated {
        ""
    } else if s.ac_connected.is_none() {
        "gpu_power"
    } else if current == "discrete" && s.ac_connected != Some(true) {
        "gpu_ac"
    } else if matches!(current, "eco" | "discrete") && cap.choices.iter().any(|v| v == "discrete") {
        "gpu_via_standard"
    } else if cap.choices.iter().any(|v| v == "discrete") {
        "gpu_ac"
    } else {
        ""
    };
    GraphicsState {
        authorize: (rog || thinkpad)
            && can_elevate
            && !reboot
            && (pending.is_some()
                || matches!(cap.status, Status::ReadOnly | Status::PermissionDenied)
                || (rog && matches!(cap.status, Status::Unavailable | Status::Unverified))),
        thinkpad,
        offers_discrete: choices.iter().any(|c| c.label == "discrete"),
        current: if matches!(current, "" | "auto") {
            "unknown"
        } else {
            current
        }
        .into(),
        policy: policy.into(),
        pending: mode("gpu_pending").into(),
        hint: hint.into(),
        status: if reboot {
            "pending_reboot".into()
        } else if pending.is_some() {
            "unverified".into()
        } else if local {
            "read_only".into()
        } else {
            raw(&json!(cap.status)).into()
        },
        condition: if let Some(pending) = pending.filter(|p| !p.reboot) {
            pending.condition.as_str().into()
        } else if !policy_reason.is_empty() {
            policy_reason.into()
        } else if cap.status != Status::Available && pending.is_none() && !local {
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
    let rgb = entry
        .value
        .strip_prefix('#')
        .filter(|s| s.len() == 6 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        .and_then(|s| u32::from_str_radix(s, 16).ok());
    LightState {
        data: entry,
        known: rgb.is_some(),
        tone: slint::Color::from_argb_encoded(0xff000000 | rgb.unwrap_or_default()),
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

fn rows(ui: &Flyout, s: &Snapshot, page: &str) -> Vec<Row> {
    let title = |key: &str| ui.global::<Words>().invoke_title(key.into()).to_string();
    let mut result = Vec::new();
    let local = s.service == "local" && !s.desktop_controls;
    let board = &s.motherboard;
    let automation = &s.automation;
    let board_row = || {
        row(
            "board",
            &format!("{}   {}", board.vendor, board.revision),
            &board.model,
        )
    };
    match page {
        "profiles" => {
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
                let mut actions = vec![
                    choice("view", Action::ProfileShow { name: name.clone() }, false),
                    choice("apply", Action::ProfileApply { name: name.clone() }, false),
                ];
                if !crate::core::profile::BUILTINS.contains(&name.as_str()) {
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
        "automation" => {
            let status = if !automation.enabled {
                "disabled"
            } else if automation.paused {
                "paused"
            } else {
                "enabled"
            };
            let mut first = row(
                "automation",
                automation.active_rule.as_deref().unwrap_or_default(),
                status,
            );
            let mut commands = vec![if automation.enabled {
                "disable"
            } else {
                "enable"
            }];
            if automation.enabled {
                commands.push(
                    if automation.paused || automation.override_until.is_some() {
                        "resume"
                    } else {
                        "pause"
                    },
                );
            }
            first.choices = model(
                commands
                    .into_iter()
                    .map(|c| choice(c, Action::Automation { command: c.into() }, false)),
            );
            result.push(first);
            if let Some(until) = automation.override_until {
                result.push(row("manual_override_until", "", &time(until)));
            }
            result.extend(automation.rules.iter().map(|rule| Row {
                literal_value: true,
                ..row("rules", "", rule)
            }));
            result.extend(s.history.iter().rev().map(|h| row("history", "", h)));
        }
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
    if page == "profiles" {
        let mut import = row("profiles", "", "");
        import.choices = [choice(
            "import",
            Action::ProfileImport {
                toml: String::new(),
            },
            false,
        )]
        .into();
        result.push(import);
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
        let header = page == "cooling" && safety::strix_header(cap);
        let detail = if header {
            title(&cap.condition)
        } else if page != "diagnostics"
            && let Some(range) = power_range(ui, cap)
        {
            range
        } else if page == "light" && safety::aura(cap) {
            let key = if !cap.writable {
                cap.condition.as_str()
            } else if cap.kind == "rgb_color" {
                if cap.condition.starts_with("Stored Static") {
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
                "battery_full"
                    if cap.controller == "asus-wmi" && cap.status == Status::Available =>
                {
                    "rog_full_tip"
                }
                "display_refresh_rate" if safety::desktop_refresh(cap) && cap.writable => {
                    "refresh_confirm"
                }
                "battery_pause" if cap.status == Status::Available => "pause_tip",
                "trackpoint_scroll" if cap.status == Status::Available => "kwin_persistence",
                "firmware" if cap.writable => "",
                _ if safety::asus_command(cap) && cap.writable => "command",
                _ => &cap.condition,
            };
            let context = title(hint);
            let controller = if cap.kind == "firmware" && cap.device.len() > 23 {
                ""
            } else {
                &cap.controller
            };
            [cap.device.as_str(), controller, &context]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("   ·   ")
        };
        // The driver exposes a disable flag. Keep its raw polarity in diagnostics.
        let mut v = match (page, cap.kind.as_str(), cap.current.as_bool()) {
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
        entry.status = control_status(cap, local);
        entry.literal_value = cap.kind == "fan_curve" && cap.verified && custom_curve(&v);
        if (!local || session_control(cap)) && page != "diagnostics" {
            let mut buttons = controls(s, cap);
            // ThinkPad input aliases reflect BIOS policy, including its exact
            // enum spellings, confirmation and restart requirement.
            if page == "input"
                && cap.controller == "Lenovo BIOS WMI"
                && matches!(cap.device.as_str(), "TrackPoint" | "TouchPad")
                && let Some(bios) = s.capabilities.iter().find(|entry| {
                    entry.kind == "firmware"
                        && entry.device == cap.device
                        && entry.controller == cap.controller
                        && entry.writable
                })
            {
                buttons = controls(s, bios);
                entry.status = control_status(bios, local);
                entry.detail = title("input_bios_tip").into();
            }
            // Each Windows custom scheme has a full GUID. Separate rows
            // keep the identifiers visible without a wide button strip.
            if cap.kind == "performance_profile"
                && cap.controller == "Windows Power API"
                && cap.writable
            {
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
                // Retain the endpoints and common panel rates. Every advertised rate
                // is still available through the numeric editor.
                let max = buttons.len() - 1;
                buttons = [0, max / 3, 2 * max / 3, max]
                    .map(|i| buttons[i].clone())
                    .into();
            }
            entry.has_preset = buttons.iter().any(|button| button.selected);
            if !matches!(
                cap.kind.as_str(),
                "battery_full" | "battery_pause" | "fan_curve" | "pump_mode" | "gpu_switch"
            ) {
                entry.selector = capability_page(&cap.kind).into();
            }
            if cap.writable
                && cap.verified
                && cap.status == Status::Available
                && (extra_rates
                    || (cap.kind == "battery_charge_limit" && !safety::asus_command(cap))
                    || matches!(
                        cap.kind.as_str(),
                        "keyboard_backlight"
                            | "display_brightness"
                            | "cpu_power_limit"
                            | "gpu_power_limit"
                            | "gpu_temperature_target"
                            | "trackpoint_speed"
                            | "trackpoint_sensitivity"
                            | "battery_charge_threshold"
                            | "rgb_color"
                    ))
            {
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
                continue;
            }
            entry.choices = model(buttons);
        }
        result.push(entry);
    }
    if page == "firmware" && !board.bios.is_empty() {
        result.push(row("BIOS", "", &board.bios));
    }
    result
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

pub fn render(ui: &Flyout, s: &Snapshot, page: &str, history: &History, minutes: u64) {
    let nav = navigation(s);
    ui.set_has_profiles(nav.contains(&"profiles"));
    let page = if nav.contains(&page) || matches!(page, "overview" | "all") {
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
    let previous = ui.get_rows();
    let mut next = if matches!(
        page,
        "overview" | "all" | "settings" | "share" | "monitoring"
    ) {
        Vec::new()
    } else {
        rows(ui, s, page)
    };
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
    for (old, entry) in previous.iter().zip(&mut next) {
        if old.choices.iter().eq(entry.choices.iter()) {
            entry.choices = old.choices;
        }
    }
    ui.set_rows(refresh(previous, next));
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
    name.into()
}

fn live_rpm(sensor: &Sensor) -> Option<f64> {
    sensor.value.filter(|rpm| {
        sensor.status == "valid" && sensor.unit == "RPM" && rpm.is_finite() && *rpm >= 0.
    })
}

fn quick_metrics(s: &Snapshot) -> Vec<Metric> {
    // The CPU summary can be the hottest package. Never substitute an
    // unrelated core or another adapter just because it has a temperature.
    let temperature = |device: &str, reading: Option<f64>| {
        let number = reading.filter(|t| t.is_finite())?;
        let sensor = s
            .sensors
            .iter()
            .filter(|v| {
                v.device == device
                    && v.kind == "temperature"
                    && v.unit == "°C"
                    && v.value == Some(number)
            })
            .min_by_key(|v| {
                let package =
                    v.name.contains("Package") || matches!(v.name.as_str(), "Tctl" | "Tdie");
                (!package, v.status != "valid")
            });
        sensor.is_none_or(|v| v.status == "valid").then_some(number)
    };
    let cpu = temperature("cpu", s.cpu.temperature_celsius);
    let gpu = s
        .gpu
        .iter()
        .filter(|g| g.state == "active")
        .find_map(|g| temperature(&g.id, g.temperature_celsius));
    let fan = s
        .sensors
        .iter()
        .filter(|v| v.kind == "fan")
        .find_map(live_rpm);
    [
        ("cpu", "CPU", cpu, "°C"),
        ("gpu", "GPU", gpu, "°C"),
        ("cooling", "fan", fan, "RPM"),
    ]
    .into_iter()
    .map(|(icon, title, number, unit)| Metric {
        icon: icon.into(),
        title: title.into(),
        value: reading(number, unit).into(),
        unit: if number.is_some() { unit } else { "" }.into(),
        // A visual ramp only. Hardware alarm thresholds are configured separately.
        warmth: if let (Some(t), "°C") = (number, unit) {
            ((t - 75.) / 20.).clamp(0., 1.) as f32
        } else {
            0.
        },
        percent: -1.,
        ..Default::default()
    })
    .collect()
}

// The slider can address every supported brightness, while the display page
// keeps just its four shortcuts and a custom editor. Never invent intermediate levels.
fn brightness_slider(s: &Snapshot, cap: &Capability, previous: &Row) -> (Vec<Choice>, i32) {
    let mut levels: Vec<u8> = cap
        .choices
        .iter()
        .filter_map(|s| s.parse().ok())
        .filter(|n| (1..=100).contains(n))
        .collect();
    levels.sort_unstable();
    levels.dedup();
    let current = cap.current.as_u64().unwrap_or_default();
    let mut closest = u64::MAX;
    let mut index = 0;
    let mut choices = Vec::with_capacity(levels.len());
    let mut change = Change {
        kind: cap.kind.clone(),
        device: Some(cap.device.clone()),
        value: Value::Null,
    };
    for level in levels {
        change.value = level.into();
        if safety::validate(s, &change).is_err() {
            continue;
        }
        let distance = current.abs_diff(level.into());
        if distance < closest {
            closest = distance;
            index = choices.len() as i32;
        }
        // A poll must not serialize another hundred identical Set actions.
        let label = format!("{level}%");
        let selected = distance == 0;
        let option = if previous.name == cap.kind
            && previous.detail == cap.device
            && let Some(mut old) = previous.choices.row_data(choices.len())
            && old.label == label
        {
            old.selected = selected;
            old
        } else {
            choice(
                &label,
                Action::Set {
                    change: change.clone(),
                },
                selected,
            )
        };
        choices.push(option);
    }
    (choices, index)
}

fn quick_row(s: &Snapshot, cap: &Capability, previous: Row) -> Row {
    let current = match cap.kind.as_str() {
        "battery_charge_limit" | "display_brightness" if cap.current.is_number() => {
            format!("{}%", cap.current)
        }
        "battery_charge_threshold" if cap.current.as_array().is_some_and(|v| v.len() == 2) => {
            format!("{} – {}%", cap.current[0], cap.current[1])
        }
        "display_refresh_rate" if cap.current.is_number() => value(cap.current.as_f64(), " Hz"),
        _ => raw(&cap.current),
    };
    let mut entry = row(&cap.kind, &cap.device, &current);
    entry.literal_value = cap.kind == "fan_curve" && cap.verified && custom_curve(&current);
    entry.selector = capability_page(&cap.kind).into();
    entry.status = control_status(cap, s.service == "local" && !s.desktop_controls);
    if safety::strix_header(cap) {
        let kind = if cap.kind == "pump_mode" {
            "pump"
        } else {
            "fan"
        };
        if let Some(rpm) = s
            .sensors
            .iter()
            .filter(|r| r.device == cap.device && r.kind == kind)
            .find_map(live_rpm)
        {
            entry.reading = value(Some(rpm), " RPM").into();
        }
    }
    if entry.status == "available" {
        // Keep only complete Set actions that pass the same capability and
        // safety checks as the detail pages. The flyout has no custom editor.
        let mut buttons = if cap.kind == "display_brightness" {
            let (buttons, level) = brightness_slider(s, cap, &previous);
            entry.level = level;
            buttons
        } else {
            controls(s, cap)
        };
        if cap.kind == "display_refresh_rate" && buttons.len() > 4 {
            // Keep the extremes and the active rate. All other choices
            // remain on the display page, reachable from the row title.
            let last = buttons.len() - 1;
            let middle = buttons
                .iter()
                .position(|b| b.selected)
                .filter(|i| (1..last).contains(i))
                .unwrap_or(last / 2);
            buttons = [0, middle, last].map(|i| buttons[i].clone()).into();
        }
        entry.has_preset = buttons.iter().any(|b| b.selected)
            && !buttons.iter().any(|b| b.label.starts_with("scheme-"));
        if entry.value.starts_with("scheme-") {
            entry.value = "custom_plan".into();
        }
        if previous.name == entry.name
            && previous.detail == entry.detail
            && previous
                .choices
                .iter()
                .map(|b| b.token)
                .eq(buttons.iter().map(|b| b.token.clone()))
        {
            entry.choices = refresh(previous.choices, buttons);
        } else {
            entry.choices = model(buttons);
        }
    }
    entry
}

fn quick_shortcuts(s: &Snapshot, previous: ModelRc<Row>) -> ModelRc<Row> {
    let caps = || {
        s.capabilities
            .iter()
            .filter(|cap| cap.status != Status::Unsupported)
    };
    let has = |kind: &str| caps().any(|cap| cap.kind == kind);
    let mut rows = Vec::new();
    for kind in [
        "thermal_profile",
        "display_refresh_rate",
        "display_brightness",
        "battery_charge_limit",
        "battery_charge_threshold",
        "keyboard_backlight",
        "display_privacy_guard",
        "keyboard_thinklight",
        "trackpoint_scroll",
        "fan_curve",
        "pump_mode",
        "rgb_effect",
        "rgb_color",
    ] {
        for cap in caps().filter(|cap| cap.kind == kind) {
            // A ThinkPad can expose both threshold interfaces per pack.
            // Prefer the pair when writable, but never hide another pack.
            let cap = match kind {
                "battery_charge_limit" if s.service != "local" || s.desktop_controls => caps()
                    .find(|pair| {
                        pair.kind == "battery_charge_threshold"
                            && pair.device == cap.device
                            && (pair.controller == "thinkpad_acpi"
                                || s.device.model.contains("ThinkPad"))
                            && !controls(s, pair).is_empty()
                    })
                    .unwrap_or(cap),
                "battery_charge_threshold"
                    if caps()
                        .any(|c| c.kind == "battery_charge_limit" && c.device == cap.device) =>
                {
                    continue;
                }
                "rgb_effect" if has("keyboard_backlight") => continue,
                "rgb_color"
                    if !cap.writable || !(safety::aura(cap) || cap.device == "keyboard") =>
                {
                    continue;
                }
                "fan_curve" | "pump_mode" if !safety::strix_header(cap) => continue,
                _ => cap,
            };
            let old = previous.row_data(rows.len()).unwrap_or_default();
            rows.push(quick_row(s, cap, old));
        }
    }
    refresh(previous, rows)
}

pub fn render_flyout(ui: &Flyout, s: &Snapshot) {
    let previous = ui.get_data();
    let local = s.service == "local";
    let mode = s
        .capabilities
        .iter()
        .find(|cap| cap.kind == "performance_profile" && cap.status != Status::Unsupported)
        .map(|cap| quick_row(s, cap, previous.mode))
        .unwrap_or_default();
    let battery = s
        .batteries
        .iter()
        .find_map(|b| b.percent.filter(|n| (0.0..=100.0).contains(n)))
        .map(|n| format!("{n:.0}%").into())
        .unwrap_or_default();
    let graphics = graphics(s, previous.graphics.choices, ui.get_can_elevate_controls());
    let shortcuts = quick_shortcuts(s, previous.shortcuts);
    let usage = if mode.name.is_empty() && graphics.status.is_empty() && shortcuts.row_count() == 0
    {
        usage(s)
    } else {
        Vec::new()
    };
    ui.set_data(QuickState {
        device: quick_device(s),
        battery,
        ac: s.ac_connected == Some(true),
        metrics: refresh(previous.metrics, quick_metrics(s)),
        mode,
        graphics,
        shortcuts,
        usage: refresh(previous.usage, usage),
        alerts: i32::try_from(s.alerts.len()).unwrap_or(i32::MAX),
    });
    ui.set_online(true);
    ui.set_local(local && !s.desktop_controls);
    ui.set_simulated(s.simulated);
    ui.set_degraded(s.service == "degraded");
    ui.set_can_inspect(
        !s.gpu.is_empty() && (!local || s.desktop_controls || safety::desktop_rog(s)),
    );
}

pub fn render_tray(tray: &Tray, s: &Snapshot) {
    let title = |key: &str| tray.global::<Words>().invoke_title(key.into());
    let mut summary = format!(
        "CPU {}   ·   GPU {}",
        value(s.cpu.temperature_celsius, "°C"),
        value(s.gpu.first().and_then(|g| g.temperature_celsius), "°C")
    );
    if let Some(f) = s
        .sensors
        .iter()
        .find(|x| x.kind == "fan" && x.status == "valid")
    {
        summary.push_str(&format!("   ·   {}", value(f.value, " RPM")));
    }
    tray.set_local(s.service == "local" && !s.desktop_controls);
    if s.service == "local" && !s.desktop_controls {
        tray.set_summary(summary.into());
        tray.set_shortcuts(Default::default());
        return;
    }
    let mut actions = Vec::new();
    if s.simulated {
        summary.insert_str(0, &format!("{}   ·   ", title("SIM")));
    }
    for cap in s.capabilities.iter().filter(|c| {
        matches!(
            c.kind.as_str(),
            "performance_profile" | "battery_charge_limit" | "keyboard_backlight" | "rgb_effect"
        )
    }) {
        if cap.kind == "performance_profile" {
            summary.push_str(&format!("   ·   {}", title(&raw(&cap.current))));
        }
        let options = controls(s, cap);
        if !options.is_empty() {
            actions.push(Group {
                title: cap.kind.as_str().into(),
                detail: format!("   ·   {}", cap.device).into(),
                actions: model(options),
            });
        }
    }
    if !s.profiles.is_empty() {
        actions.push(Group {
            title: "profiles".into(),
            detail: "".into(),
            actions: model(
                s.profiles
                    .iter()
                    .map(|p| choice(p, Action::ProfileApply { name: p.clone() }, false)),
            ),
        });
    }
    if s.automation.enabled {
        let command = if s.automation.paused {
            "resume"
        } else {
            "pause"
        };
        actions.push(Group {
            title: "automation".into(),
            detail: "".into(),
            actions: [choice(
                command,
                Action::Automation {
                    command: command.into(),
                },
                false,
            )]
            .into(),
        });
    }
    if !s.alerts.is_empty() {
        summary.push_str(&format!("   ·   ! {}", s.alerts.len()));
    }
    tray.set_summary(summary.into());
    let previous = tray.get_shortcuts();
    for (old, entry) in previous.iter().zip(&mut actions) {
        if old.actions.iter().eq(entry.actions.iter()) {
            entry.actions = old.actions;
        }
    }
    tray.set_shortcuts(refresh(previous, actions));
}
