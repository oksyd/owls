//! Shared device selection and live readings for the tray and its quick panel.
use super::{
    Access, Action, Capability, Change, Choice, Flyout, Group, Metric, QuickState, Row, Sensor,
    Snapshot, Status, Tray, Words, automation, capability_page, channel_access, choice,
    control_status, control_text, controls, custom_curve, display_levels, graphics, model,
    quick_device, raw, reading, refresh, row, safety, shortcuts, usage, value,
};
use serde_json::Value;
use slint::{Model, ModelRc, SharedString};

fn live_rpm(sensor: &Sensor) -> Option<f64> {
    sensor.value.filter(|rpm| {
        sensor.status == "valid" && sensor.unit == "RPM" && rpm.is_finite() && *rpm >= 0.
    })
}

fn live_readings(s: &Snapshot) -> [Option<f64>; 3] {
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
    [cpu, gpu, fan]
}

fn quick_metrics(s: &Snapshot) -> Vec<Metric> {
    let [cpu, gpu, fan] = live_readings(s);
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

fn brightness_slider(s: &Snapshot, cap: &Capability, previous: &Row) -> (Vec<Choice>, f32) {
    let levels = display_levels(s, cap);
    let current = u32::try_from(cap.current.as_u64().unwrap_or_default()).unwrap_or(u32::MAX);
    // A reported value can lie between firmware steps. Position the thumb
    // there so either arrow reaches the next supported value in that direction.
    let index = match levels.binary_search(&current) {
        Ok(i) => i as f32,
        Err(i) if i == 0 || i == levels.len() => i as f32 - 0.5,
        Err(i) => {
            let (a, b) = (levels[i - 1], levels[i]);
            (i - 1) as f32 + (current - a) as f32 / (b - a) as f32
        }
    };
    let mut choices = Vec::with_capacity(levels.len());
    let mut change = Change {
        kind: cap.kind.clone(),
        device: Some(cap.device.clone()),
        value: Value::Null,
    };
    for level in levels {
        change.value = level.into();
        // A poll must not serialize another hundred identical Set actions.
        let label = format!("{level}%");
        let selected = current == level;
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

fn quick_row(s: &Snapshot, cap: &Capability, previous: Row, can_elevate: bool) -> Row {
    let current = control_text(&cap.kind, &cap.current);
    let mut entry = row(&cap.kind, &cap.device, &current);
    entry.literal_value = cap.kind == "fan_curve" && cap.verified && custom_curve(&current);
    entry.selector = capability_page(&cap.kind).into();
    let access = channel_access(s, cap, can_elevate);
    entry.status = control_status(cap, access);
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
    if matches!(access, Access::Writable | Access::Command) {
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

fn channels<'s>(s: &'s Snapshot, kinds: &[&str]) -> Vec<&'s Capability> {
    let caps = || {
        s.capabilities
            .iter()
            .filter(|cap| cap.status != Status::Unsupported)
    };
    let has = |kind: &str| caps().any(|cap| cap.kind == kind);
    let mut channels = Vec::new();
    for &kind in kinds {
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
                // A backlight and an effect address different controls. Only
                // suppress an empty fallback when another lighting row exists.
                "rgb_effect"
                    if has("keyboard_backlight") && cap.current.is_null() && !cap.writable =>
                {
                    continue;
                }
                "rgb_color"
                    if !cap.writable || !(safety::aura(cap) || cap.device == "keyboard") =>
                {
                    continue;
                }
                "fan_curve" | "pump_mode" if !safety::strix_header(cap) => continue,
                _ => cap,
            };
            channels.push(cap);
        }
    }
    channels
}

fn quick_shortcuts(s: &Snapshot, previous: ModelRc<Row>, can_elevate: bool) -> ModelRc<Row> {
    let caps = channels(
        s,
        &[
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
        ],
    );
    let rows = caps
        .into_iter()
        .enumerate()
        .map(|(index, cap)| {
            quick_row(
                s,
                cap,
                previous.row_data(index).unwrap_or_default(),
                can_elevate,
            )
        })
        .collect();
    refresh(previous, rows)
}

// A second pack may be much larger than the internal battery. Only
// combine measured energy when every pack supplies compatible units.
fn battery_summary(packs: &[crate::core::Battery]) -> SharedString {
    let percent = |pack: &crate::core::Battery| pack.percent.filter(|n| (0.0..=100.0).contains(n));
    match packs {
        [] => return SharedString::default(),
        [one] => {
            return percent(one)
                .map(|n| format!("{n:.0}%").into())
                .unwrap_or_default();
        }
        _ => {}
    }
    let totals = packs.iter().try_fold((0., 0.), |(energy, capacity), pack| {
        let full = pack.full_wh.filter(|n| n.is_finite() && *n > 0.)?;
        let remaining = pack
            .remaining_wh
            .filter(|n| (0.0..=full).contains(n))
            .or_else(|| percent(pack).map(|n| full * (n / 100.)))?;
        Some((energy + remaining, capacity + full))
    });
    if let Some((energy, full)) = totals
        && full.is_finite()
    {
        return format!("{:.0}%", energy / full * 100.).into();
    }
    if let [first, second] = packs {
        let level = |p| {
            percent(p)
                .map(|n| format!("{n:.0}%"))
                .unwrap_or_else(|| "—".into())
        };
        return format!("{} / {}", level(first), level(second)).into();
    }
    format!("×{}", packs.len()).into()
}

pub fn render_flyout(ui: &Flyout, s: &Snapshot) {
    let previous = ui.get_data();
    let can_elevate = ui.get_can_elevate_controls();
    let local = s.service == "local";
    let mode = s
        .capabilities
        .iter()
        .find(|cap| cap.kind == "performance_profile" && cap.status != Status::Unsupported)
        .map(|cap| quick_row(s, cap, previous.mode, can_elevate))
        .unwrap_or_default();
    let battery = battery_summary(&s.batteries);
    let graphics = graphics(s, previous.graphics.choices, can_elevate);
    let shortcuts = quick_shortcuts(s, previous.shortcuts, can_elevate);
    let usage = if shortcuts::project(ui, &mode, !graphics.status.is_empty(), &shortcuts) {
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
    let [cpu, gpu, fan] = live_readings(s);
    let mut summary = format!("CPU {}   ·   GPU {}", value(cpu, "°C"), value(gpu, "°C"));
    if fan.is_some() {
        summary.push_str(&format!("   ·   {}", value(fan, " RPM")));
    }
    tray.set_local(s.service == "local" && !s.desktop_controls);

    let mut actions = Vec::new();
    if s.simulated {
        summary.insert_str(0, &format!("{}   ·   ", title("SIM")));
    }
    for cap in channels(
        s,
        &[
            "performance_profile",
            "battery_charge_limit",
            "battery_charge_threshold",
            "keyboard_backlight",
            "rgb_effect",
        ],
    ) {
        if cap.kind == "performance_profile" {
            summary.push_str(&format!("   ·   {}", title(&raw(&cap.current))));
        }
        if !matches!(
            channel_access(s, cap, false),
            Access::Writable | Access::Command
        ) {
            continue;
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
    if s.service != "local" && !s.profiles.is_empty() {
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
    if s.service != "local"
        && let Some(command) = automation::pause_action(&s.automation)
    {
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

#[cfg(test)]
mod tests {
    use super::super::super::fixture;
    use super::*;
    use crate::core::guidance::Reason;
    use serde_json::json;

    #[test]
    fn temporary_charge_blocks_only_its_pack_and_allows_restore_on_battery() {
        let (mut state, _) = fixture::sample().unwrap();
        fixture::thinkpad(&mut state);
        state.simulated = false;
        state.ac_connected = Some(false);
        let mut second = state.batteries[0].clone();
        second.id = "BAT1".into();
        state.batteries.push(second);
        state.batteries[0].start = Some(0);
        state.batteries[0].end = Some(100);
        let pair = state
            .capabilities
            .iter_mut()
            .find(|c| c.kind == "battery_charge_threshold")
            .unwrap();
        let mut other = pair.clone();
        pair.current = json!([0, 100]);
        other.device = "BAT1".into();
        other.id.push_str(".BAT1");
        state.capabilities.push(other);
        let full = state
            .capabilities
            .iter_mut()
            .find(|c| c.kind == "battery_full")
            .unwrap();
        full.current = json!(true);
        full.source = "service".into();

        let find = |kind: &str, device: &str| {
            state
                .capabilities
                .iter()
                .find(|c| c.kind == kind && c.device == device)
                .unwrap()
        };
        let pair = find("battery_charge_threshold", "BAT0");
        assert_eq!(
            channel_access(&state, pair, false),
            Access::Blocked(Reason::RestoreCharge)
        );
        let blocked = quick_row(&state, pair, Row::default(), false);
        assert_eq!(blocked.status, "blocked");
        assert_eq!(blocked.choices.row_count(), 0);
        let other = find("battery_charge_threshold", "BAT1");
        let active = quick_row(&state, other, Row::default(), false);
        assert_eq!(active.status, "available");
        assert!(active.choices.row_count() > 0);
        let full = find("battery_full", "BAT0");
        assert_eq!(channel_access(&state, full, false), Access::Writable);
        let restore = controls(&state, full);
        assert_eq!(restore.len(), 1);
        assert_eq!(restore[0].label, "restore");
    }

    #[test]
    fn power_commands_require_ac_but_safe_thermal_modes_remain_available() {
        let (mut state, _) = fixture::sample().unwrap();
        fixture::flow_power(&mut state);
        state.ac_connected = Some(false);
        let power = state
            .capabilities
            .iter()
            .find(|c| c.kind == "cpu_power_limit")
            .unwrap();
        assert_eq!(
            channel_access(&state, power, false),
            Access::Blocked(Reason::ConnectAc)
        );
        let thermal = state
            .capabilities
            .iter()
            .find(|c| c.kind == "thermal_profile")
            .unwrap();
        assert_eq!(channel_access(&state, thermal, false), Access::Command);
        assert_eq!(controls(&state, thermal).len(), 2);

        state.ac_connected = Some(true);
        assert_eq!(channel_access(&state, power, false), Access::Command);
        assert!(!controls(&state, power).is_empty());
    }
}
