//! Local destinations stay available while the hardware service reconnects.
use super::{Flyout, Section, Tool, ToolChoice, Words, model, view};
use crate::core::{
    Capability, Snapshot, Status,
    control::Control,
    guidance::{self, Access},
};
use slint::{ComponentHandle, Model, ModelRc, SharedString};

pub(super) const LOCAL: &[&str] = &["settings", "updates", "about"];

pub(super) fn render(ui: &Flyout, device: Option<(&Snapshot, &[&str])>) {
    let pages = device.map_or(LOCAL, |(_, pages)| pages);
    let previous = ui.get_pages();
    if previous.row_count() != pages.len()
        || previous.iter().zip(pages).any(|(old, new)| old != *new)
    {
        ui.set_sections(model(sections(pages)));
        ui.set_pages(model(pages.iter().copied().map(SharedString::from)));
    }
    if ui.get_page() != "all" {
        return;
    }
    let mut tools = page_tools(ui, pages, device.is_some());
    if let Some((snapshot, pages)) = device {
        add_hardware(ui, snapshot, pages, &mut tools);
    }
    // A telemetry poll must not rebuild focused search results.
    if !ui.get_tools().iter().eq(tools.iter().cloned()) {
        ui.set_tools(model(tools));
    }
}

fn page_tools(ui: &Flyout, pages: &[&str], online: bool) -> Vec<Tool> {
    let words = ui.global::<Words>();
    let title = |key: &str| words.invoke_title(key.into());
    let mut tools = Vec::new();
    let latest = ui.get_last_change();
    if !latest.status.is_empty() {
        tools.push(Tool {
            title: title("changes"),
            page: "changes".into(),
            detail: title(&latest.status),
            terms: format!(
                "history recent changes last change {}",
                title("last_change")
            )
            .into(),
            ..Default::default()
        });
    }
    // Updates and About live under Settings online, and are also direct
    // destinations while the service is unavailable.
    let nested = online.then_some(["updates", "about"]);
    for page in pages.iter().copied().chain(nested.into_iter().flatten()) {
        let aliases = match page {
            "share" => format!("png specs memory {}", title("memory")),
            "updates" => format!("proxy http {}", title("http_proxy")),
            "settings" => format!(
                "language theme {} {}",
                title("language"),
                title("appearance")
            ),
            _ => String::new(),
        };
        tools.push(Tool {
            title: title(page),
            page: page.into(),
            terms: format!("{page} {aliases}").into(),
            ..Default::default()
        });
    }
    tools
}

// A matching mode such as Eco opens Graphics without constructing a command.
fn add_hardware(ui: &Flyout, snapshot: &Snapshot, pages: &[&str], tools: &mut Vec<Tool>) {
    let words = ui.global::<Words>();
    let title = |key: &str| words.invoke_title(key.into());
    // Keep the original name for navigation. A localized built-in or a
    // user-defined name that happens to be a translation key is only a label.
    if pages.contains(&"profiles") {
        for name in super::profiles::names(snapshot) {
            let display = view::automation::profile_name(name, &|key| title(key).to_string());
            tools.push(Tool {
                title: display.into(),
                page: "profiles".into(),
                kind: "profile".into(),
                device: name.as_str().into(),
                terms: format!("profile {name} {}", title("profiles")).into(),
                detail: if snapshot.profile.as_ref() == Some(name) {
                    title("active")
                } else {
                    SharedString::default()
                },
                ..Default::default()
            });
        }
    }
    if pages.contains(&"automation") {
        for entry in &snapshot.automation.rule_details {
            let rule = &entry.rule;
            tools.push(Tool {
                title: rule.name.as_str().into(),
                page: "automation".into(),
                kind: "rule".into(),
                shortcut: Default::default(),
                device: rule.name.as_str().into(),
                warning: !rule.disabled && entry.error.is_some(),
                detail: title(if rule.disabled {
                    "disabled"
                } else if entry.error.is_some() {
                    "error"
                } else if snapshot.automation.active_rule.as_ref() == Some(&rule.name) {
                    "active"
                } else {
                    "enabled"
                }),
                terms: format!(
                    "automation rule {} {} {}",
                    title("rules"),
                    title("automation"),
                    rule.profile
                )
                .into(),
            });
        }
    }
    for (cap, mut tool) in channels(ui, snapshot, pages) {
        if tool.page.is_empty() {
            continue;
        }
        tool.shortcut = view::shortcuts::for_channel(ui, cap);
        let page = tool.page.as_str();
        let key = view::channel_title(cap);
        let device = view::device_key(Some(snapshot), &cap.device);
        let mut terms = format!(
            "{} {key} {page} {device} {} {} {} {}",
            cap.kind,
            title(&device),
            title(&cap.kind),
            words.invoke_quick_title(cap.kind.as_str().into()),
            title(page)
        );
        match cap.kind.as_str() {
            "display_brightness" | "display_refresh_rate" => terms.push_str(" screen"),
            "gpu_switch" => terms.push_str(" graphics mode igpu dgpu"),
            "keyboard_backlight" => {
                terms.push_str(&format!(" keyboard light {}", title("keyboard_light")))
            }
            _ => {}
        }
        let access = guidance::inspect(snapshot, cap, ui.get_can_elevate_controls());
        tool.warning = matches!(access, Access::Blocked(_));
        tool.detail = match access {
            Access::Command => SharedString::default(),
            Access::Blocked(_) | Access::ReadOnly => title(&view::control_status(cap, access)),
            Access::Writable if !cap.readable || cap.current.is_null() => title("available"),
            Access::Writable if cap.kind == "gpu_switch" => {
                words.invoke_graphics(view::raw(&cap.current).into())
            }
            Access::Writable => {
                let value = view::channel_value(ui, cap, page);
                if view::named_plan(cap, &cap.current)
                    || cap.kind == "fan_curve" && view::custom_curve(&value)
                {
                    value.into()
                } else {
                    title(&value)
                }
            }
        };
        if view::turbo_needs_ac(snapshot, cap) {
            terms.push_str(&format!(" turbo {}", title("turbo")));
            tool.detail = title("turbo_ac");
        }
        for choice in &cap.choices {
            if cap.kind == "display_refresh_rate" && choice.parse::<u32>().is_ok() {
                terms.push_str(&format!(" {choice}Hz"));
                continue;
            }
            if view::windows_power_plan(cap) && choice.starts_with("scheme-") {
                if let Some(name) = view::plan_label(cap, choice) {
                    terms.push_str(&format!(" {name}"));
                }
                continue;
            }
            let label = if cap.kind == "gpu_switch" {
                words.invoke_graphics(choice.into())
            } else {
                title(choice)
            };
            terms.push_str(&format!(" {choice} {label}"));
        }
        tool.terms = terms.into();
        // Graphics mode opens the page itself. Keep its slot and include
        // its state, modes and star on the same keyboard-selectable result.
        if cap.kind == "gpu_switch"
            && let Some(entry) = tools.iter_mut().find(|entry| entry.page == tool.page)
        {
            *entry = tool;
        } else {
            tools.push(tool);
        }
    }
}

/// Search, diagnostics and recent changes share the same destinations.
pub(super) fn destination(cap: &Capability, pages: &[&str]) -> Option<&'static str> {
    if cap.kind == "gpu_switch" && cap.status != Status::Unsupported {
        Some("gpu")
    } else if Control::supports(&cap.kind) {
        view::channel_page(cap)
    } else {
        None
    }
    .filter(|page| pages.contains(page))
}

pub(super) fn channels<'a>(
    ui: &'a Flyout,
    snapshot: &'a Snapshot,
    pages: &'a [&str],
) -> impl Iterator<Item = (&'a Capability, Tool)> {
    let mut labels = std::collections::HashMap::new();
    for cap in &snapshot.capabilities {
        *labels.entry(view::channel_title(cap)).or_insert(0usize) += 1;
    }
    snapshot.capabilities.iter().map(move |cap| {
        let graphics = cap.kind == "gpu_switch";
        let page = destination(cap, pages).unwrap_or_default();
        let key = view::channel_title(cap);
        let mut name = ui.global::<Words>().invoke_title(key.into());
        // Prefix repeated controls so even a truncated hit identifies its
        // target. A second battery may support only some of the same actions.
        let pack = cap.kind.starts_with("battery_")
            && snapshot.batteries.len() > 1
            && snapshot.batteries.iter().any(|b| b.id == cap.device);
        if (labels[key] > 1 || pack) && !cap.device.is_empty() && key != cap.device {
            name = format!("{} · {name}", view::device_label(ui, snapshot, &cap.device)).into();
        }
        let mut tool = Tool {
            title: name,
            page: page.into(),
            ..Default::default()
        };
        if !graphics && !page.is_empty() {
            tool.kind = cap.kind.as_str().into();
            tool.device = cap.device.as_str().into();
        }
        (cap, tool)
    })
}

// Navigate the actual rendered rows, using the page name across polls.
pub(super) fn browse(
    sections: ModelRc<Section>,
    history: bool,
    current: SharedString,
    key: SharedString,
) -> SharedString {
    use slint::platform::Key;
    let pressed = |k: Key| key.starts_with(char::from(k));
    let mut rows = Vec::new();
    if history {
        rows.push(model(["changes".into()]));
    }
    for section in sections.iter() {
        rows.extend(section.rows.iter());
    }
    let position = rows
        .iter()
        .enumerate()
        .find_map(|(r, row)| row.iter().position(|page| page == current).map(|c| (r, c)));
    if pressed(Key::Return) {
        return position.map(|_| current).unwrap_or_default();
    }
    let Some(end) = rows.len().checked_sub(1) else {
        return SharedString::default();
    };
    let (row, col) = position.unwrap_or_default();
    let (r, c) = if pressed(Key::Home) || pressed(Key::PageUp) {
        (0, 0)
    } else if pressed(Key::End) || pressed(Key::PageDown) {
        (end, 1)
    } else if pressed(Key::UpArrow) {
        position.map_or((end, 1), |_| (row.saturating_sub(1), col))
    } else if pressed(Key::DownArrow) {
        position.map_or((0, 0), |_| ((row + 1).min(end), col))
    } else if pressed(Key::LeftArrow) {
        (row, 0)
    } else if pressed(Key::RightArrow) {
        (row, 1)
    } else {
        return SharedString::default();
    };
    rows[r].row_data(c.min(rows[r].row_count() - 1)).unwrap()
}

// A route survives changes to its localized title and list position. If a
// device disappears, Enter must not open the row that took its place.
pub(super) fn find(results: ModelRc<Tool>, query: SharedString, choice: ToolChoice) -> i32 {
    if choice.page.is_empty() || choice.query != query {
        return if results.row_count() == 0 { -1 } else { 0 };
    }
    results
        .iter()
        .position(|tool| {
            tool.page == choice.page && tool.kind == choice.kind && tool.device == choice.device
        })
        .map_or(-1, |i| i as i32)
}

fn normalize(text: &str) -> String {
    text.to_lowercase().replace(['_', '-', '.'], " ")
}

pub(super) fn matches(tools: ModelRc<Tool>, query: SharedString) -> ModelRc<Tool> {
    let query = normalize(&query);
    let query = query.trim();
    if query.is_empty() {
        return ModelRc::default();
    }
    let mut found = Vec::new();
    for tool in tools.iter() {
        let name = normalize(&tool.title);
        // An exact page key such as "gpu" outranks a label like "GPU fan".
        let rank = if name == query || (tool.kind.is_empty() && tool.page == query) {
            0
        } else if name.starts_with(query) {
            1
        } else if name.contains(query) {
            2
        } else {
            let terms = normalize(&tool.terms);
            if !query
                .split_whitespace()
                .all(|word| name.contains(word) || terms.contains(word))
            {
                continue;
            }
            3
        };
        found.push((rank, tool));
    }
    found.sort_by_key(|(rank, _)| *rank);
    model(found.into_iter().map(|(_, tool)| tool))
}

fn sections(pages: &[&str]) -> Vec<Section> {
    let mut device = Vec::new();
    let mut rules = Vec::new();
    let mut system = Vec::new();
    for &page in pages {
        match page {
            "monitoring" => system.insert(0, page.into()),
            "performance" | "gpu" | "cooling" | "battery" | "display" | "light" | "input"
            | "firmware" => device.push(page.into()),
            "profiles" | "automation" | "alerts" => rules.push(page.into()),
            _ => system.push(page.into()),
        }
    }
    [("device", device), ("rules", rules), ("system", system)]
        .into_iter()
        .filter(|(_, items)| !items.is_empty())
        .map(|(title, items): (_, Vec<SharedString>)| Section {
            title: title.into(),
            rows: model(items.chunks(2).map(|row| model(row.iter().cloned()))),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_keeps_each_enabled_page_once_and_omits_empty_groups() {
        let pages = ["board", "cooling", "light", "monitoring", "settings"];
        let groups = sections(&pages);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].title, "device");
        assert_eq!(groups[1].title, "system");
        let entries = groups
            .iter()
            .flat_map(|group| group.rows.iter())
            .flat_map(|row| row.iter().collect::<Vec<_>>())
            .map(|item| item.to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            entries,
            ["cooling", "light", "monitoring", "board", "settings"]
        );
        assert!(sections(&[]).is_empty());
        let rules = sections(&["profiles", "automation", "alerts"]);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].title, "rules");
        assert_eq!(rules[0].rows.row_count(), 2);
        assert_eq!(rules[0].rows.row_data(1).unwrap().row_count(), 1);
    }
}
