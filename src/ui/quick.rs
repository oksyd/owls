//! Shared device selection and live readings for the tray and its quick panel.
use super::{
    Access, Action, Capability, Change, Choice, Flyout, GraphicsState, Group, HomeItem, Metric,
    QuickState, Reason, Row, Sensor, Snapshot, Status, Tray, Words, automation, capability_page,
    channel_access, choice, control_status, control_text, controls, custom_curve, display_levels,
    graphics, model, quick_device, raw, reading, refresh, row, safety, shortcuts, usage, value,
};
use serde_json::Value;
use slint::{Model, ModelRc, SharedString};

fn live_rpm(sensor: &Sensor) -> Option<f64> {
    sensor.value.filter(|rpm| {
        sensor.status == "valid" && sensor.unit == "RPM" && rpm.is_finite() && *rpm >= 0.
    })
}

fn live_readings(s: &Snapshot, items: &[HomeItem]) -> [Option<f64>; 3] {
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
        .find_map(|sensor| live_rpm(sensor).map(|rpm| (sensor, rpm)))
        .filter(|(sensor, _)| {
            // A hidden fan shortcut no longer displays the reading. Keep
            // its RPM in the footer, but never duplicate a visible header.
            !items.iter().any(|item| {
                !item.hidden && item.kind == "fan_curve" && item.device == sensor.device
            })
        })
        .map(|(_, rpm)| rpm);
    [cpu, gpu, fan]
}

fn quick_metrics(s: &Snapshot, items: &[HomeItem]) -> Vec<Metric> {
    let [cpu, gpu, fan] = live_readings(s, items);
    [
        ("cpu", "CPU", cpu, "°C"),
        ("gpu", "GPU", gpu, "°C"),
        ("cooling", "fan", fan, "RPM"),
    ]
    .into_iter()
    .filter_map(|(icon, title, number, unit)| {
        let n = number?;
        Some(Metric {
            icon: icon.into(),
            title: title.into(),
            value: reading(number, unit).into(),
            unit: unit.into(),
            // A visual ramp only. Hardware alarm thresholds are configured separately.
            warmth: if unit == "°C" {
                ((n - 75.) / 20.).clamp(0., 1.) as f32
            } else {
                0.
            },
            percent: -1.,
            ..Default::default()
        })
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

fn presets(s: &Snapshot, cap: &Capability) -> Vec<Choice> {
    let mut buttons = controls(s, cap);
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
    buttons
}

fn quick_row(s: &Snapshot, cap: &Capability, previous: Row, can_elevate: bool) -> Row {
    let current = control_text(&cap.kind, &cap.current);
    let mut entry = row(&cap.kind, &cap.device, &current);
    entry.literal_value = cap.kind == "fan_curve" && cap.verified && custom_curve(&current);
    entry.selector = capability_page(&cap.kind).into();
    let access = channel_access(s, cap, can_elevate);
    entry.status = control_status(cap, access);
    match access {
        Access::Command => entry.value = "command".into(),
        Access::Blocked(Reason::Authorize) if cap.current.is_null() => {
            entry.value = "enable_controls".into();
        }
        _ => {}
    }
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
        let buttons = if cap.kind == "display_brightness" {
            let (buttons, level) = brightness_slider(s, cap, &previous);
            entry.level = level;
            entry.direct = super::reversible_level(s, cap);
            buttons
        } else {
            presets(s, cap)
        };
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

fn channels(s: &Snapshot, can_elevate: bool) -> Vec<&Capability> {
    let caps = || {
        s.capabilities
            .iter()
            .filter(|cap| cap.status != Status::Unsupported)
    };
    let has = |kind: &str| caps().any(|cap| cap.kind == kind);
    let mut channels = Vec::new();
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
                // A backlight and an effect address different controls. Only
                // suppress an empty fallback when another lighting row exists.
                "rgb_effect"
                    if has("keyboard_backlight")
                        && cap.current.is_null()
                        && !cap.writable
                        && cap.choices.is_empty() =>
                {
                    continue;
                }
                "rgb_color"
                    if !(safety::aura(cap) || cap.device == "keyboard")
                        || (!cap.writable
                            && channel_access(s, cap, can_elevate)
                                != Access::Blocked(Reason::Authorize)) =>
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

struct Layout<'s> {
    mode: Option<&'s Capability>,
    graphics: GraphicsState,
    channels: Vec<&'s Capability>,
    items: Vec<HomeItem>,
}

fn layout<'s>(
    s: &'s Snapshot,
    order: &ModelRc<HomeItem>,
    previous: ModelRc<Choice>,
    can_elevate: bool,
) -> Layout<'s> {
    let channels = channels(s, can_elevate);
    // A Windows plan is independent of the ROG firmware preset. Keep the
    // plan on the Performance page when the notebook has its own control.
    let mode = s.capabilities.iter().find(|cap| {
        cap.kind == "performance_profile"
            && cap.status != Status::Unsupported
            && !channels.iter().any(|c| c.kind == "thermal_profile")
            && (cap.controller != "Windows Power API" || (cap.writable && cap.choices.len() > 1))
    });
    let graphics = graphics(s, previous, can_elevate);
    let items = shortcuts::ordered(
        order,
        mode.is_some(),
        !graphics.status.is_empty(),
        &channels,
    );
    Layout {
        mode,
        graphics,
        channels,
        items,
    }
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
    let layout = layout(
        s,
        &ui.get_home_order(),
        previous.graphics.choices,
        can_elevate,
    );
    let mode = layout
        .mode
        .map(|cap| quick_row(s, cap, previous.mode, can_elevate))
        .unwrap_or_default();
    let battery = battery_summary(&s.batteries);
    let rows = layout
        .channels
        .into_iter()
        .enumerate()
        .map(|(index, cap)| {
            quick_row(
                s,
                cap,
                previous.shortcuts.row_data(index).unwrap_or_default(),
                can_elevate,
            )
        })
        .collect();
    let shortcuts = refresh(previous.shortcuts, rows);
    let metrics = quick_metrics(s, &layout.items);
    let usage = if shortcuts::project(ui, layout.items) {
        usage(s)
    } else {
        Vec::new()
    };
    ui.set_data(QuickState {
        device: quick_device(s),
        automation: automation::summary(s),
        battery,
        ac: s.ac_connected == Some(true),
        metrics: refresh(previous.metrics, metrics),
        mode,
        graphics: layout.graphics,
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

fn menu(s: &Snapshot, layout: &Layout<'_>, can_elevate: bool) -> Vec<Group> {
    let mut actions = Vec::new();
    for item in layout.items.iter().filter(|item| !item.hidden) {
        let options = if item.kind == "gpu_switch" {
            // Keep the current mode selectable when leaving Optimized.
            layout.graphics.choices.clone()
        } else {
            let cap = if item.kind == "performance_profile" {
                layout.mode
            } else {
                layout.channels.get(item.index as usize).copied()
            };
            let Some(cap) = cap else { continue };
            if !matches!(
                channel_access(s, cap, can_elevate),
                Access::Writable | Access::Command
            ) {
                continue;
            }
            // Use the detail page's brightness presets rather than one
            // menu entry for every possible position on the slider.
            model(presets(s, cap))
        };
        if options.iter().all(|option| option.selected) {
            continue;
        }
        let cooling = matches!(item.kind.as_str(), "fan_curve" | "pump_mode");
        actions.push(Group {
            title: if cooling {
                item.device.clone()
            } else {
                item.kind.clone()
            },
            detail: if item.multiple && !cooling {
                format!("   ·   {}", item.device).into()
            } else {
                SharedString::default()
            },
            actions: options,
        });
    }
    // Saved profiles and the automation pause action are independent of
    // the visibility of individual hardware controls.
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
        && let Some(action) = automation::pause_action(&s.automation)
    {
        actions.push(Group {
            title: "automation".into(),
            detail: "".into(),
            actions: [action].into(),
        });
    }
    actions
}

pub fn render_tray(tray: &Tray, ui: &Flyout, s: &Snapshot) {
    let can_elevate = ui.get_can_elevate_controls();
    let layout = layout(s, &ui.get_home_order(), Default::default(), can_elevate);
    let title = |key: &str| tray.global::<Words>().invoke_title(key.into());
    let [cpu, gpu, fan] = live_readings(s, &[]);
    let mut summary = Vec::new();
    if s.simulated {
        summary.push(title("SIM").to_string());
    }
    for (label, number) in [("CPU", cpu), ("GPU", gpu)] {
        if number.is_some() {
            summary.push(format!("{label} {}", value(number, "°C")));
        }
    }
    if fan.is_some() {
        summary.push(value(fan, " RPM"));
    }
    if let Some(mode) = layout.mode.filter(|cap| !cap.current.is_null()) {
        summary.push(title(&raw(&mode.current)).to_string());
    }
    if !s.alerts.is_empty() {
        summary.push(format!("! {}", s.alerts.len()));
    }
    if summary.is_empty() {
        summary.push(title("monitoring").to_string());
    }
    tray.set_local(s.service == "local" && !s.desktop_controls);
    tray.set_summary(summary.join("   ·   ").into());
    let mut actions = menu(s, &layout, can_elevate);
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

    fn ordered_layout<'s>(s: &'s Snapshot, preferences: &[(&str, bool)]) -> Layout<'s> {
        let order = model(preferences.iter().map(|&(key, hidden)| HomeItem {
            key: key.into(),
            hidden,
            ..Default::default()
        }));
        layout(s, &order, Default::default(), false)
    }

    #[test]
    fn native_menu_follows_visible_order_and_uses_bounded_presets() {
        let (mut s, mut history) = fixture::sample().unwrap();
        fixture::quick_panel(&mut s, &mut history, false);
        s.profiles.push("Travel".into());
        s.automation.enabled = true;
        s.capabilities.push(Capability {
            kind: "gpu_policy".into(),
            current: json!("auto"),
            ..Default::default()
        });
        let order = [
            ("display_brightness/internal", false),
            ("performance_profile/", true),
            ("gpu_switch/", false),
            ("charge/BAT0", true),
        ];
        let layout = ordered_layout(&s, &order);
        let groups = menu(&s, &layout, false);
        assert!(groups.iter().map(|g| g.title.as_str()).eq([
            "display_brightness",
            "gpu_switch",
            "display_refresh_rate",
            "keyboard_backlight",
            "profiles",
            "automation"
        ]));
        assert!(
            groups[0]
                .actions
                .iter()
                .map(|a| a.label.to_string())
                .eq(["25%", "50%", "75%", "100%"])
        );
        let gpu = &groups[1].actions;
        assert!(gpu.iter().any(|a| a.label == "auto" && a.selected));
        assert!(gpu.iter().any(|a| a.label == "hybrid" && !a.selected));
        assert!(
            groups[4]
                .actions
                .iter()
                .any(|a| a.label == "Travel" && a.literal)
        );
        for group in &groups[..4] {
            for action in group.actions.iter() {
                let Action::Set { change } = serde_json::from_str(&action.token).unwrap() else {
                    panic!("Only hardware previews belong in a hardware menu");
                };
                safety::validate(&s, &change).unwrap();
            }
        }
        s.capabilities.push(Capability {
            kind: "gpu_pending".into(),
            reboot: true,
            ..Default::default()
        });
        let pending = ordered_layout(&s, &order);
        assert!(
            !menu(&s, &pending, false)
                .iter()
                .any(|g| g.title == "gpu_switch")
        );
    }

    #[test]
    fn native_menu_keeps_charge_shortcuts_bound_to_their_pack() {
        let (mut s, _) = fixture::sample().unwrap();
        fixture::thinkpad(&mut s);
        let mut pack = s.batteries[0].clone();
        pack.id = "BAT1".into();
        s.batteries.push(pack);
        let mut second = s
            .capabilities
            .iter()
            .find(|cap| cap.kind == "battery_charge_limit")
            .unwrap()
            .clone();
        second.device = "BAT1".into();
        second.id.push_str(".BAT1");
        s.capabilities.push(second);
        let layout = ordered_layout(&s, &[("charge/BAT1", false), ("charge/BAT0", true)]);
        let groups = menu(&s, &layout, false);
        assert_eq!(groups[0].title, "battery_charge_limit");
        assert!(groups[0].detail.contains("BAT1"));
        assert!(!groups.iter().any(|g| g.title == "battery_charge_threshold"));
        for option in groups[0].actions.iter() {
            let action = serde_json::from_str::<Action>(&option.token).unwrap();
            assert!(
                matches!(action, Action::Set { change } if change.device.as_deref() == Some("BAT1"))
            );
        }
    }

    #[test]
    fn compact_readings_follow_live_sensors_and_visible_fan_controls() {
        let (mut s, _) = fixture::sample().unwrap();
        fixture::strix(&mut s);
        let layout = ordered_layout(&s, &[]);
        let metrics = quick_metrics(&s, &layout.items);
        assert!(metrics.iter().map(|m| m.title.as_str()).eq(["CPU", "GPU"]));
        let hidden = ordered_layout(&s, &[("fan_curve/cpu-fan", true)]);
        let metrics = quick_metrics(&s, &hidden.items);
        assert_eq!(metrics.len(), 3);
        assert_eq!(metrics[2].value, "1250");
        for sensor in &mut s.sensors {
            sensor.status = "cached".into();
        }
        assert!(quick_metrics(&s, &[]).is_empty());
    }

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
    fn rog_presets_and_lighting_use_independent_desktop_commands() {
        let (mut s, _) = fixture::sample().unwrap();
        fixture::add_graphics(&mut s);
        fixture::rog_tray(&mut s, true);
        s.ac_connected = None;
        let layout = ordered_layout(&s, &[]);
        assert!(layout.mode.is_none());
        let menu = menu(&s, &layout, false);
        assert_eq!(menu[0].title, "thermal_profile");
        assert!(
            menu[0]
                .actions
                .iter()
                .map(|c| c.label)
                .eq(["silent", "balanced"])
        );
        assert!(
            menu.iter()
                .all(|group| group.actions.iter().all(|c| !c.selected))
        );
        let ordered = ordered_layout(
            &s,
            &[
                ("rgb_color/keyboard", false),
                ("thermal_profile/system", true),
            ],
        );
        assert_eq!(ordered.items[0].kind, "rgb_color");
        assert!(ordered.items[1].hidden);
        s.capabilities.retain(|cap| cap.source == "HID");
        let hid = ordered_layout(&s, &[]);
        assert_eq!(hid.channels.len(), 3);
        for cap in hid.channels {
            assert_eq!(channel_access(&s, cap, false), Access::Command);
            assert!(!controls(&s, cap).is_empty());
        }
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
