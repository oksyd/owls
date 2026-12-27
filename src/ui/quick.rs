//! Shared device selection and live readings for the tray and its quick panel.
use super::{
    Access, Action, Capability, Choice, Flyout, GraphicsState, Group, HomeItem, QuickState, Reason,
    Row, Sensor, Snapshot, Status, Tray, Words, automation, capability_page, channel_access,
    channel_change, choice, control_label, control_status, controls, custom_curve, display_levels,
    graphics, model, quick_device, refresh, refresh_choices, row, safety, shortcuts, value,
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

fn brightness_slider(
    s: &Snapshot,
    cap: &Capability,
    previous: &Row,
    entry: &mut Row,
) -> Vec<Choice> {
    let levels = display_levels(s, cap);
    // Keep the reported percentage even when it lies between firmware steps.
    entry.level = cap.current.as_u64().map_or(-1., |n| n as f32);
    let values = levels.iter().map(|&n| n as f32);
    entry.values = if previous.values.iter().eq(values.clone()) {
        previous.values.clone()
    } else {
        model(values)
    };
    entry.direct = super::reversible_level(s, cap);
    let same_display = previous.name == cap.kind && previous.detail == cap.device;
    let mut change = channel_change(cap, Value::Null);
    if levels.len() > 1 {
        entry.edit_token = if same_display && !previous.edit_token.is_empty() {
            previous.edit_token.clone()
        } else {
            super::token(&Action::Set {
                change: change.clone(),
            })
        };
    }
    let mut choices = Vec::with_capacity(levels.len());
    for level in levels {
        change.value = level.into();
        // A poll must not serialize another hundred identical Set actions.
        let label = format!("{level}%");
        let selected = cap.current == level;
        let option = if same_display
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
    choices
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
    let current = control_label(cap, &cap.current);
    let mut entry = row(
        &cap.kind,
        &super::device_key(Some(s), &cap.device),
        &current,
    );
    entry.literal_value = super::named_plan(cap, &cap.current)
        || cap.kind == "fan_curve" && cap.verified && custom_curve(&current);
    entry.selector = capability_page(&cap.kind).into();
    let access = channel_access(s, cap, can_elevate);
    entry.status = control_status(cap, access);
    match access {
        Access::Command => entry.value = SharedString::default(),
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
        // Presets and exact input share the detail page's validated levels.
        let mut buttons = if cap.kind == "display_brightness" {
            brightness_slider(s, cap, &previous, &mut entry)
        } else {
            presets(s, cap)
        };
        if let Some(notice) = super::panel_notice(s, cap, &mut buttons) {
            entry.notice = notice.into();
        }
        // Only offer a switch with a known state and a validated opposite action.
        if access == Access::Writable
            && cap.current.is_boolean()
            && let [first, second] = buttons.as_slice()
            && first.selected != second.selected
        {
            let next = if first.selected { second } else { first };
            entry.toggle_token = next.token.clone();
        }
        // The compact strip cannot fit arbitrary Windows plan names.
        entry.has_preset = buttons.iter().any(|b| b.selected)
            && !(super::windows_power_plan(cap)
                && cap.choices.iter().any(|k| k.starts_with("scheme-")));
        entry.choices = refresh_choices(previous.choices, buttons);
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
    // Offer optional toggles only when the device reports the current
    // setting and the detail page can validate both alternatives.
    channels.extend(caps().filter(|cap| {
        shortcuts::OPTIONAL.contains(&cap.kind.as_str())
            && cap.current.is_boolean()
            && channel_access(s, cap, can_elevate) == Access::Writable
            && controls(s, cap).len() == 2
    }));
    channels
}

struct Layout<'s> {
    mode: Option<&'s Capability>,
    windows_plan: bool,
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
    // Prefer a working firmware control. A driver placeholder must not
    // hide the Windows plan or take its place when the user changes it.
    let thermal = || channels.iter().filter(|c| c.kind == "thermal_profile");
    let mode = s.capabilities.iter().find(|cap| {
        if cap.kind != "performance_profile" || cap.status == Status::Unsupported {
            return false;
        }
        if !super::windows_power_plan(cap) {
            return thermal().next().is_none();
        }
        cap.choices.len() > 1
            && matches!(
                channel_access(s, cap, can_elevate),
                Access::Writable | Access::Blocked(Reason::Authorize)
            )
            && !thermal().any(|c| {
                matches!(
                    channel_access(s, c, can_elevate),
                    Access::Writable | Access::Command
                )
            })
    });
    let graphics = graphics(s, previous, can_elevate);
    let items = shortcuts::ordered(
        s,
        order,
        mode.is_some(),
        !graphics.status.is_empty(),
        &channels,
    );
    Layout {
        mode,
        windows_plan: mode.is_some_and(super::windows_power_plan),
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
    let picker = ui.get_picker();
    let can_elevate = ui.get_can_elevate_controls();
    let local = s.service == "local";
    let mut layout = layout(
        s,
        &ui.get_home_order(),
        previous.graphics.choices.clone(),
        can_elevate,
    );
    let mode = layout
        .mode
        .map(|cap| quick_row(s, cap, previous.mode, can_elevate))
        .unwrap_or_default();
    let battery = battery_summary(&s.batteries);
    let rows: Vec<_> = layout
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
    // Never transfer a live interaction to another device or set of choices
    // when a poll reuses a row. Ordinary reading updates keep the menu open.
    let draft = ui.get_level_draft();
    if !draft.kind.is_empty() || !picker.is_empty() {
        let visible = &layout.items[..layout.items.partition_point(|item| !item.hidden)];
        let stable = visible.iter().cloned().eq(ui.get_home_visible().iter());
        if !picker.is_empty() {
            let same_choices = visible
                .iter()
                .find(|item| item.key == picker)
                .is_some_and(|item| {
                    if item.kind == "gpu_switch" {
                        return layout.graphics.choices == previous.graphics.choices;
                    }
                    let index = item.index as usize;
                    previous
                        .shortcuts
                        .row_data(index)
                        .zip(rows.get(index))
                        .is_some_and(|(old, new)| old.choices == new.choices)
                });
            if !stable || !same_choices {
                ui.set_picker(Default::default());
            }
        }
        if !draft.kind.is_empty() {
            let same_slider = rows.iter().enumerate().any(|(i, row)| {
                row.name == draft.kind
                    && row.detail == draft.device
                    && previous.shortcuts.row_data(i).as_ref() == Some(row)
            });
            if !stable || !same_slider {
                ui.set_level_draft(Default::default());
            }
        }
    }
    let shortcuts = refresh(previous.shortcuts, rows);
    if let Some(item) = layout.items.iter().find(|item| item.kind == "gpu_switch") {
        layout.graphics.shortcut = item.clone();
    }
    shortcuts::project(ui, layout.items);
    ui.set_data(QuickState {
        device: quick_device(s),
        automation: automation::summary(s),
        battery,
        ac: s.ac_connected == Some(true),
        mode,
        windows_plan: layout.windows_plan,
        graphics: layout.graphics,
        shortcuts,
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
        let (options, device) = if item.kind == "gpu_switch" {
            // Keep the current mode selectable when leaving Optimized.
            (layout.graphics.choices.clone(), SharedString::default())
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
            (model(presets(s, cap)), cap.device.as_str().into())
        };
        if options.iter().all(|option| option.selected) {
            continue;
        }
        let cooling = matches!(item.kind.as_str(), "fan_curve" | "pump_mode");
        actions.push(Group {
            // Labels may be localized or anonymized. Keep the same device
            // binding used by the actual actions for opening its full page.
            kind: item.kind.clone(),
            device,
            title: if cooling {
                item.device.clone()
            } else if item.kind == "performance_profile" && layout.windows_plan {
                "windows.power_scheme".into()
            } else {
                item.kind.clone()
            },
            detail: if item.multiple && !cooling {
                item.device_label.clone()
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
            kind: "profiles".into(),
            actions: model(super::super::profiles::names(s).map(|p| {
                choice(
                    p,
                    Action::ProfileApply { name: p.clone() },
                    s.profile.as_ref() == Some(p),
                )
            })),
            ..Default::default()
        });
    }
    if s.service != "local"
        && let Some(action) = automation::pause_action(&s.automation)
    {
        actions.push(Group {
            title: "automation".into(),
            kind: "automation".into(),
            actions: [action].into(),
            ..Default::default()
        });
    }
    actions
}

fn tray_summary(
    s: &Snapshot,
    layout: &Layout<'_>,
    title: impl Fn(&str) -> SharedString,
) -> SharedString {
    let mut summary = Vec::new();
    if automation::warnings(s).next().is_some() {
        summary.push(title("rule_attention").to_string());
    }
    if let Some(name) = s.profile.as_deref().filter(|_| s.service != "local") {
        let mut profile = automation::profile_name(name, &|key| title(key).to_string());
        if profile.chars().count() > 20 {
            profile = format!("{}…", profile.chars().take(19).collect::<String>());
        }
        summary.push(format!("{} {profile}", title("profile")));
    } else if let Some(cap) = layout
        .mode
        .or_else(|| {
            layout
                .channels
                .iter()
                .copied()
                .find(|c| c.kind == "thermal_profile")
        })
        .filter(|c| c.readable && c.verified)
        && let Some(mode) = cap.current.as_str()
    {
        summary.push(
            super::plan_label(cap, mode)
                .unwrap_or_else(|| title(&control_label(cap, &cap.current)).to_string()),
        );
    }
    // A policy isn't a physical GPU reading. Pending requests also stay
    // separate from modes the device has already reported.
    let gpu = &layout.graphics;
    if matches!(gpu.hint.as_str(), "gpu_restart" | "gpu_verify") {
        let status = if gpu.hint == "gpu_restart" {
            "pending_reboot"
        } else {
            "unverified"
        };
        let pending = match gpu.pending.as_str() {
            mode @ ("eco" | "hybrid" | "discrete" | "auto") => format!(" {}", title(mode)),
            _ => String::new(),
        };
        summary.push(format!("GPU{pending} ({})", title(status)));
    } else if gpu.policy == "auto" {
        let active = if gpu.current == "unknown" {
            String::new()
        } else {
            format!(" ({})", title(&gpu.current))
        };
        summary.push(format!("GPU {}{active}", title("auto")));
    } else if !gpu.current.is_empty() && gpu.current != "unknown" {
        summary.push(format!("GPU {}", title(&gpu.current)));
    }

    // Never describe one pack's limit as a system-wide charge setting.
    if let [pack] = s.batteries.as_slice() {
        if s.capabilities
            .iter()
            .any(|c| c.kind == "battery_full" && c.device == pack.id && c.current == true)
        {
            summary.push(title("battery_full").to_string());
        } else if let Some(cap) = layout.channels.iter().find(|c| {
            matches!(
                c.kind.as_str(),
                "battery_charge_limit" | "battery_charge_threshold"
            ) && c.device == pack.id
                && c.readable
                && c.verified
                && !c.current.is_null()
        }) {
            summary.push(format!(
                "{} {}",
                title(&cap.kind),
                control_label(cap, &cap.current)
            ));
        }
    }
    if summary.is_empty() {
        let [cpu, gpu, fan] = live_readings(s);
        for (label, number) in [("CPU", cpu), ("GPU", gpu)] {
            if number.is_some() {
                summary.push(format!("{label} {}", value(number, "°C")));
            }
        }
        if fan.is_some() {
            summary.push(value(fan, " RPM"));
        }
    }
    if s.simulated {
        summary.insert(0, title("SIM").to_string());
    }
    if !s.alerts.is_empty() {
        summary.push(format!("! {}", s.alerts.len()));
    }
    if summary.is_empty() {
        summary.push(title("monitoring").to_string());
    }
    summary.join("   ·   ").into()
}

pub fn render_tray(tray: &Tray, ui: &Flyout, s: &Snapshot) {
    let can_elevate = ui.get_can_elevate_controls();
    let layout = layout(s, &ui.get_home_order(), Default::default(), can_elevate);
    let title = |key: &str| tray.global::<Words>().invoke_title(key.into());
    tray.set_local(s.service == "local" && !s.desktop_controls);
    tray.set_summary(tray_summary(s, &layout, title));
    tray.set_has_controls(!layout.items.is_empty() || ui.get_home_order().row_count() > 0);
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
            ("display_refresh_rate/internal", false),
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
        assert_eq!(groups[0].kind, "display_brightness");
        assert_eq!(groups[0].device, "internal");
        assert_eq!(groups[1].kind, "gpu_switch");
        assert_eq!(groups[4].kind, "profiles");
        assert_eq!(groups[5].kind, "automation");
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
        let backlight = &groups[3].actions;
        assert!(backlight.iter().map(|a| a.label).eq([
            "off",
            "backlight_low",
            "backlight_mid",
            "backlight_high"
        ]));
        assert!(backlight.row_data(2).unwrap().selected);
        let profiles = &groups[4].actions;
        let first = profiles.row_data(0).unwrap();
        assert!(first.label == "Travel" && first.literal);
        assert!(profiles.iter().any(|a| a.label == "balanced" && a.selected));
        let summary = tray_summary(&s, &layout, |key| key.into());
        assert!(summary.contains("GPU auto (hybrid)"));
        assert!(summary.contains("80%") && !summary.contains("°C"));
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
            current: json!("discrete"),
            ..Default::default()
        });
        let pending = ordered_layout(&s, &order);
        let summary = tray_summary(&s, &pending, |key| key.into());
        assert!(summary.contains("GPU discrete (pending_reboot)") && !summary.contains("hybrid"));
        assert!(
            !menu(&s, &pending, false)
                .iter()
                .any(|g| g.title == "gpu_switch")
        );
    }

    #[test]
    fn tray_keeps_custom_names_literal_and_hides_power_plan_ids() {
        let (mut s, _) = fixture::sample().unwrap();
        let summary = |s: &Snapshot| {
            tray_summary(s, &ordered_layout(s, &[]), |key| format!("<{key}>").into())
        };
        s.profile = Some("quiet".into());
        assert!(summary(&s).contains("<profile> quiet"));
        s.profile = None;
        let plan = s
            .capabilities
            .iter_mut()
            .find(|c| c.kind == "performance_profile")
            .unwrap();
        plan.controller = "Windows Power API".into();
        let id = "scheme-0123456789abcdef0123456789abcdef";
        plan.current = json!(id);
        plan.choices.push(id.into());
        assert!(summary(&s).contains("<custom_plan>") && !summary(&s).contains("scheme-"));
        let plan = s
            .capabilities
            .iter_mut()
            .find(|c| super::super::windows_power_plan(c))
            .unwrap();
        plan.choice_labels.insert(id.into(), "quiet".into());
        assert!(summary(&s).contains("quiet") && !summary(&s).contains("<quiet>"));
        s.capabilities.clear();
        assert!(summary(&s).contains("°C"));
    }

    #[test]
    fn display_defaults_follow_the_adjustable_panel_and_respect_saved_keys() {
        let (mut state, mut history) = fixture::sample().unwrap();
        fixture::quick_panel(&mut state, &mut history, false);
        let key = "display_refresh_rate/internal";
        let shows_rate = |state: &Snapshot, order: &[(&str, bool)]| {
            ordered_layout(state, order)
                .items
                .iter()
                .any(|item| item.key == key && !item.hidden)
        };
        assert!(!shows_rate(&state, &[]));
        assert!(shows_rate(&state, &[(key, false)]));
        // Session-level refresh can still work while brightness needs the service.
        state.service = "local".into();
        state.simulated = false;
        assert!(shows_rate(&state, &[]));
        assert!(!shows_rate(&state, &[(key, true)]));
        state.service = "ready".into();
        state
            .capabilities
            .iter_mut()
            .find(|c| c.kind == "display_brightness")
            .unwrap()
            .device = "other".into();
        assert!(shows_rate(&state, &[]));
    }

    #[test]
    fn optional_toggles_need_a_reading_and_previewable_choices() {
        let (mut s, mut history) = fixture::sample().unwrap();
        fixture::quick_panel(&mut s, &mut history, false);
        let key = "display_panel_overdrive/internal";
        let default = ordered_layout(&s, &[]);
        assert!(
            default
                .items
                .iter()
                .any(|item| item.key == key && item.hidden)
        );
        let enabled = ordered_layout(&s, &[(key, false)]);
        let group = menu(&s, &enabled, false)
            .into_iter()
            .find(|g| g.title == "display_panel_overdrive")
            .unwrap();
        assert_eq!(group.actions.row_count(), 2);
        for option in group.actions.iter() {
            let Action::Set { change } = serde_json::from_str(&option.token).unwrap() else {
                panic!("Expected a previewable overdrive setting")
            };
            assert_eq!(change.device.as_deref(), Some("internal"));
            assert_eq!(change.value, option.selected);
            safety::prepare(&s, &change).unwrap();
        }
        let index = s
            .capabilities
            .iter()
            .position(|c| c.kind == "display_panel_overdrive")
            .unwrap();
        let missing = |s: &Snapshot| {
            ordered_layout(s, &[(key, false)])
                .items
                .iter()
                .all(|item| item.key != key)
        };
        s.capabilities[index].current = Value::Null;
        assert!(missing(&s));
        s.capabilities[index].current = json!(false);
        s.capabilities[index].writable = false;
        assert!(missing(&s));
    }

    #[test]
    fn other_backlight_ranges_keep_their_hardware_levels() {
        let (mut s, mut history) = fixture::sample().unwrap();
        fixture::quick_panel(&mut s, &mut history, false);
        let cap = s
            .capabilities
            .iter_mut()
            .find(|c| c.kind == "keyboard_backlight")
            .unwrap();
        cap.max = Some(6);
        cap.step = Some(2);
        let groups = menu(&s, &ordered_layout(&s, &[]), false);
        let group = groups
            .iter()
            .find(|g| g.title == "keyboard_backlight")
            .unwrap();
        assert!(
            group
                .actions
                .iter()
                .map(|a| a.label)
                .eq(["0", "2", "4", "6"])
        );
        assert!(group.actions.row_data(1).unwrap().selected);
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
        assert_eq!(groups[0].kind, "battery_charge_limit");
        assert_eq!(groups[0].device, "BAT1");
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
    fn pack_labels_never_replace_the_target_or_depend_on_menu_order() {
        let (mut s, _) = fixture::sample().unwrap();
        fixture::thinkpad(&mut s);
        s.profiles.clear();
        let first = "battery-0123456789abcdef";
        let second = "battery-9876543210fedcba";
        s.batteries[0].id = first.into();
        s.capabilities.retain(|c| c.kind == "battery_charge_limit");
        s.capabilities[0].device = first.into();
        let single = ordered_layout(&s, &[]);
        assert_eq!(single.items[0].device_label, "battery");
        let mut pack = s.batteries[0].clone();
        pack.id = second.into();
        s.batteries.push(pack);
        let mut limit = s.capabilities[0].clone();
        limit.device = second.into();
        limit.id.push_str(".second");
        s.capabilities.insert(0, limit);
        let layout = ordered_layout(&s, &[]);
        let groups = menu(&s, &layout, false);
        assert_eq!(groups.len(), 2);
        for (i, (name, id)) in [("Battery 2", second), ("Battery 1", first)]
            .into_iter()
            .enumerate()
        {
            assert_eq!(layout.items[i].device_label, name);
            assert_eq!(layout.items[i].device, id);
            assert_eq!(groups[i].detail, name);
            assert_eq!(groups[i].device, id);
            let row = quick_row(&s, layout.channels[i], Row::default(), false);
            assert_eq!(row.detail, name);
            for choice in groups[i].actions.iter().chain(row.choices.iter()) {
                let action = serde_json::from_str::<Action>(&choice.token).unwrap();
                assert!(
                    matches!(action, Action::Set { change } if change.device.as_deref() == Some(id))
                );
            }
        }
        let sensor = Sensor {
            device: second.into(),
            name: format!("{second} power"),
            ..Default::default()
        };
        assert_eq!(super::super::sensor_name(&s, &sensor), "Battery 2 power");
    }

    #[test]
    fn tray_summary_uses_only_live_sensors_and_active_adapters() {
        let (mut board, _) = fixture::sample().unwrap();
        fixture::strix(&mut board);
        assert_eq!(live_readings(&board)[2], Some(1250.));
        for sensor in &mut board.sensors {
            sensor.status = "cached".into();
        }
        assert_eq!(live_readings(&board), [None; 3]);

        let (mut s, mut history) = fixture::sample().unwrap();
        fixture::quick_panel(&mut s, &mut history, false);
        assert_eq!(live_readings(&s), [Some(48.), Some(42.), Some(2100.)]);
        s.cpu.temperature_celsius = None;
        s.gpu[0].state = "suspended".into();
        s.sensors.last_mut().unwrap().status = "cached".into();
        assert_eq!(live_readings(&s), [None; 3]);
        s.cpu.temperature_celsius = Some(85.);
        s.gpu[1].temperature_celsius = Some(39.);
        assert_eq!(live_readings(&s), [Some(85.), Some(39.), None]);
        s.cpu.temperature_celsius = Some(48.);
        s.sensors[0].status = "cached".into();
        assert_eq!(live_readings(&s), [None, Some(39.), None]);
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
        assert!(
            ordered
                .items
                .iter()
                .any(|item| item.key == "thermal_profile/system" && item.hidden)
        );
        assert!(!menu.iter().any(|group| group.kind.starts_with("rgb_")));
        assert!(
            super::menu(&s, &ordered, false)
                .iter()
                .any(|group| group.kind == "rgb_color")
        );
        assert!(
            !super::menu(&s, &ordered, false)
                .iter()
                .any(|group| group.title == "thermal_profile")
        );
        s.capabilities.retain(|cap| cap.source == "HID");
        let hid = ordered_layout(&s, &[]);
        assert_eq!(hid.channels.len(), 3);
        for cap in hid.channels {
            assert_eq!(channel_access(&s, cap, false), Access::Command);
            assert!(!controls(&s, cap).is_empty());
        }
    }

    #[test]
    fn white_keyboard_has_only_brightness_even_with_saved_rgb_shortcuts() {
        let (mut state, _) = fixture::sample().unwrap();
        fixture::add_graphics(&mut state);
        fixture::rog_backlight(&mut state);
        let layout = ordered_layout(
            &state,
            &[
                ("rgb_color/keyboard", false),
                ("rgb_effect/keyboard", false),
            ],
        );
        assert!(
            layout
                .items
                .iter()
                .all(|item| !item.kind.starts_with("rgb_"))
        );
        let groups = menu(&state, &layout, false);
        assert!(groups.iter().all(|group| !group.title.starts_with("rgb_")));
        let backlight = groups
            .iter()
            .find(|group| group.title == "keyboard_backlight")
            .unwrap();
        assert_eq!(backlight.actions.row_count(), 4);
        assert!(backlight.actions.iter().all(|item| !item.selected));
    }

    #[test]
    fn unavailable_firmware_keeps_the_windows_plan_separate() {
        let (mut s, _) = fixture::sample().unwrap();
        fixture::add_graphics(&mut s);
        fixture::rog_tray(&mut s, true);
        let plan = s
            .capabilities
            .iter_mut()
            .find(|c| c.kind == "performance_profile")
            .unwrap();
        plan.choices.push("performance".into());
        plan.status = Status::Available;
        plan.writable = true;
        assert!(ordered_layout(&s, &[]).mode.is_none());

        let thermal = s
            .capabilities
            .iter_mut()
            .find(|c| c.kind == "thermal_profile")
            .unwrap();
        thermal.status = Status::Unavailable;
        thermal.writable = false;
        thermal.choices.clear();
        let fallback = ordered_layout(&s, &[]);
        assert!(fallback.windows_plan);
        assert!(fallback.items.iter().any(|i| i.kind == "thermal_profile"));
        let groups = menu(&s, &fallback, false);
        assert!(!groups.iter().any(|g| g.title == "thermal_profile"));
        let plan = groups
            .iter()
            .find(|g| g.title == "windows.power_scheme")
            .unwrap();
        let next = plan.actions.iter().find(|a| !a.selected).unwrap();
        assert!(
            matches!(serde_json::from_str::<Action>(&next.token).unwrap(),
            Action::Set { change } if change.kind == "performance_profile" && change.value == "performance")
        );

        fixture::rog_tray(&mut s, false);
        let plan = s
            .capabilities
            .iter_mut()
            .find(|c| c.kind == "performance_profile")
            .unwrap();
        plan.choices.push("performance".into());
        let locked = layout(&s, &Default::default(), Default::default(), true);
        assert!(locked.windows_plan);
        assert!(locked.items.iter().any(|i| i.kind == "thermal_profile"));
        assert!(menu(&s, &locked, true).is_empty());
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

    #[test]
    fn the_turbo_placeholder_never_enters_the_native_menu() {
        let (mut s, _) = fixture::sample().unwrap();
        fixture::flow_power(&mut s);
        let index = s
            .capabilities
            .iter()
            .position(|c| c.kind == "thermal_profile")
            .unwrap();
        for ac in [Some(false), None] {
            s.ac_connected = ac;
            let thermal = &s.capabilities[index];
            let row = quick_row(&s, thermal, Row::default(), false);
            assert_eq!(row.notice, "turbo_ac");
            assert!(row.choices.row_data(2).unwrap().token.is_empty());
            let groups = menu(&s, &ordered_layout(&s, &[]), false);
            let actions = &groups
                .iter()
                .find(|g| g.title == "thermal_profile")
                .unwrap()
                .actions;
            assert_eq!(actions.row_count(), 2);
            assert!(actions.iter().all(|a| !a.token.is_empty()));
            // Once the owner has polled the firmware it omits Turbo entirely.
            s.capabilities[index].choices.truncate(2);
        }
        let mut other = s.capabilities[index].clone();
        other.controller = "other".into();
        assert!(!super::super::turbo_needs_ac(&s, &other));
        s.ac_connected = Some(true);
        let row = quick_row(&s, &s.capabilities[index], Row::default(), false);
        assert!(row.notice.is_empty());
        assert_eq!(row.choices.row_count(), 2);
    }
}
