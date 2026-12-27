//! Home preferences only store stable control identities. Never persist a
//! hardware value, menu index, or serialized request as a shortcut.
use super::super::QuickControls;
use super::{
    Access, Capability, Flyout, HomeItem, Snapshot, channel_access, device_key, model, refresh,
};
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, Model, ModelRc};
use std::collections::HashMap;

// These controls are available in the editor, but don't expand an existing
// user's panel until they explicitly enable them.
pub(super) const OPTIONAL: [&str; 5] = [
    "cpu_boost",
    "display_panel_overdrive",
    "display_auto_brightness",
    "rgb_lightbar",
    "trackpoint_press_to_select",
];

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Shortcut {
    key: String,
    #[serde(default)]
    hidden: bool,
}

impl From<&Shortcut> for HomeItem {
    fn from(item: &Shortcut) -> Self {
        Self {
            key: item.key.as_str().into(),
            hidden: item.hidden,
            ..Default::default()
        }
    }
}

fn channel(kind: &str) -> &str {
    // The same pack can switch between a single limit and a threshold pair.
    match kind {
        "battery_charge_threshold" | "battery_charge_limit" => "charge",
        _ => kind,
    }
}

fn item(kind: &str, device: &str, index: usize) -> HomeItem {
    HomeItem {
        key: format!("{}/{device}", channel(kind)).into(),
        kind: kind.into(),
        device: device.into(),
        index: index as i32,
        ..Default::default()
    }
}

/// Resolve saved keys against the current inventory before building either
/// surface. The panel may be hidden and still hold an older set of rows.
pub(super) fn ordered(
    snapshot: &Snapshot,
    order: &ModelRc<HomeItem>,
    mode: bool,
    graphics: bool,
    channels: &[&Capability],
) -> Vec<HomeItem> {
    let mut items = Vec::new();
    if mode {
        items.push(item("performance_profile", "", 0));
    }
    if graphics {
        items.push(item("gpu_switch", "", 0));
    }
    let mut counts = HashMap::new();
    for (index, cap) in channels.iter().enumerate() {
        *counts.entry(channel(&cap.kind)).or_insert(0) += 1;
        items.push(item(&cap.kind, &cap.device, index));
    }
    // Start with the everyday control for each display and keyboard.
    // Keep standalone refresh and lighting controllers directly accessible.
    let adjustable = |kind: &str, device: &str| {
        channels.iter().any(|cap| {
            cap.kind == kind
                && cap.device == device
                && matches!(
                    channel_access(snapshot, cap, false),
                    Access::Writable | Access::Command
                )
        })
    };
    let preferences: HashMap<_, _> = order
        .iter()
        .enumerate()
        .map(|(position, p)| (p.key, (position, p.hidden)))
        .collect();
    for item in &mut items {
        item.device_label = device_key(Some(snapshot), &item.device).as_ref().into();
        item.multiple = counts
            .get(channel(&item.kind))
            .is_some_and(|&count| count > 1);
        item.hidden = preferences.get(&item.key).map_or_else(
            || match item.kind.as_str() {
                "display_refresh_rate" => adjustable("display_brightness", &item.device),
                "rgb_effect" | "rgb_color" => adjustable("keyboard_backlight", &item.device),
                kind => OPTIONAL.contains(&kind),
            },
            |&(_, hidden)| hidden,
        );
    }
    items.sort_by_key(|item| {
        let position = preferences
            .get(&item.key)
            .map_or(usize::MAX, |&(position, _)| position);
        // Group hidden controls in the editor without changing saved slots.
        // Direct controls come first among items without a saved position.
        let priority = match item.kind.as_str() {
            "thermal_profile" => 0,
            "performance_profile" => 1,
            "display_brightness" => 2,
            _ => 3,
        };
        (item.hidden, position, priority)
    });
    items
}

pub(super) fn project(ui: &Flyout, items: Vec<HomeItem>) {
    let visible = items[..items.partition_point(|i| !i.hidden)].to_vec();
    ui.set_home_items(refresh(ui.get_home_items(), items));
    ui.set_home_visible(refresh(ui.get_home_visible(), visible));
}

/// Detail pages and search point to the same slot as the tray. In
/// particular, only the charge interface actually on the panel gets a star.
pub(crate) fn for_channel(ui: &Flyout, cap: &Capability) -> HomeItem {
    if cap.status == super::Status::Unsupported {
        return HomeItem::default();
    }
    ui.get_home_items()
        .iter()
        .find(|item| {
            item.kind == cap.kind.as_str()
                && match cap.kind.as_str() {
                    "gpu_switch" => true,
                    "performance_profile" => ui.get_data().mode.detail == cap.device.as_str(),
                    _ => item.device == cap.device.as_str(),
                }
        })
        .unwrap_or_default()
}

pub(crate) fn install(ui: &Flyout, saved: &[Shortcut]) -> bool {
    if ui
        .get_home_order()
        .iter()
        .eq(saved.iter().map(HomeItem::from))
    {
        return false;
    }
    ui.set_home_order(model(saved.iter().map(HomeItem::from)));
    true
}

// Only immutable lists of persisted keys participate in history. A poll,
// repaint or failed save must never consume an Undo or recreate a command.
const HISTORY_LIMIT: usize = 32;

pub(crate) fn bind(ui: &Flyout, save: impl Fn(&Flyout, &[Shortcut]) -> bool + 'static) {
    let weak = ui.as_weak();
    ui.global::<QuickControls>().on_arrange(move |key, action| {
        let Some(ui) = weak.upgrade() else { return };
        let editing = ui.get_page() == "shortcuts";
        if ui.get_lock_shortcuts() || (!editing && !matches!(action.as_str(), "show" | "hide")) {
            return;
        }
        let Some(next) = edit(&ui, &key, &action) else {
            return;
        };
        let previous = ui.get_home_order();
        if !save(&ui, &next) || !editing {
            return;
        }

        let mut undo: Vec<_> = ui.get_home_undo().iter().collect();
        let mut redo: Vec<_> = ui.get_home_redo().iter().collect();
        match action.as_str() {
            "undo" => {
                undo.pop();
                redo.push(previous);
            }
            "redo" => {
                redo.pop();
                undo.push(previous);
            }
            _ => {
                redo.clear();
                if undo.len() == HISTORY_LIMIT {
                    undo.remove(0);
                }
                undo.push(previous);
            }
        }
        ui.set_home_undo(model(undo));
        ui.set_home_redo(model(redo));
    });
}

fn preferences(order: &ModelRc<HomeItem>) -> Vec<Shortcut> {
    order
        .iter()
        .map(|item| Shortcut {
            key: item.key.to_string(),
            hidden: item.hidden,
        })
        .collect()
}

pub(crate) fn edit(ui: &Flyout, key: &str, action: &str) -> Option<Vec<Shortcut>> {
    let order = ui.get_home_order();
    let restore = |history: ModelRc<ModelRc<HomeItem>>| {
        let last = history.row_data(history.row_count().checked_sub(1)?)?;
        Some(preferences(&last))
    };
    match action {
        "reset" => (order.row_count() > 0).then(Vec::new),
        "undo" => restore(ui.get_home_undo()),
        "redo" => restore(ui.get_home_redo()),
        _ => {
            let devices: Vec<_> = ui.get_home_items().iter().collect();
            arrange(preferences(&order), &devices, key, action)
        }
    }
}

/// Keep absent devices in their slots. A momentary disconnect must not
/// erase a preference or redirect an edit to a different battery or header.
fn arrange(
    mut saved: Vec<Shortcut>,
    devices: &[HomeItem],
    key: &str,
    action: &str,
) -> Option<Vec<Shortcut>> {
    for item in devices {
        if !saved.iter().any(|p| p.key == item.key.as_str()) {
            saved.push(Shortcut {
                key: item.key.to_string(),
                hidden: item.hidden,
            });
        }
    }
    if action == "show-all" {
        let mut changed = false;
        for pref in &mut saved {
            if pref.hidden && devices.iter().any(|item| item.key == pref.key.as_str()) {
                pref.hidden = false;
                changed = true;
            }
        }
        return changed.then_some(saved);
    }
    let active = devices.iter().position(|item| item.key == key)?;
    let index = saved.iter().position(|p| p.key == key)?;
    match action {
        "show" if saved[index].hidden => saved[index].hidden = false,
        "hide" if !saved[index].hidden => saved[index].hidden = true,
        "toggle" => saved[index].hidden = !saved[index].hidden,
        "top" if active > 0 && !devices[active].hidden => {
            // Rotate only the visible controls. Hidden and disconnected
            // devices keep their exact positions in the persisted order.
            let mut position = index;
            for neighbor in devices[..active].iter().rev() {
                let destination = saved.iter().position(|p| p.key == neighbor.key.as_str())?;
                saved.swap(position, destination);
                position = destination;
            }
        }
        "up" | "down" if !devices[active].hidden => {
            let neighbor = if action == "up" {
                active.checked_sub(1)?
            } else {
                active + 1
            };
            let other = &devices.get(neighbor).filter(|other| !other.hidden)?.key;
            let destination = saved.iter().position(|p| p.key == other.as_str())?;
            saved.swap(index, destination);
        }
        _ => return None,
    }
    Some(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_controls_stay_hidden_until_explicitly_enabled() {
        let boost = Capability {
            kind: "cpu_boost".into(),
            device: "system".into(),
            ..Default::default()
        };
        let items = ordered(
            &Snapshot::default(),
            &Default::default(),
            true,
            true,
            &[&boost],
        );
        assert!(items[2].hidden);
        let edit = |key, action| arrange(Vec::new(), &items, key, action).unwrap();
        let moved = edit("gpu_switch/", "up");
        assert!(moved[2].hidden);
        assert!(!edit("cpu_boost/system", "toggle")[2].hidden);
        assert!(!edit("", "show-all")[2].hidden);
    }

    #[test]
    fn promoting_a_later_control_rotates_only_visible_devices() {
        let order = model(
            [
                ("performance_profile/", false),
                ("charge/BAT1", false),
                ("charge/BAT0", true),
                ("gpu_switch/", false),
                ("display_brightness/internal", false),
            ]
            .map(|(key, hidden)| HomeItem {
                key: key.into(),
                hidden,
                ..Default::default()
            }),
        );
        let brightness = Capability {
            kind: "display_brightness".into(),
            device: "internal".into(),
            ..Default::default()
        };
        let battery = Capability {
            kind: "battery_charge_limit".into(),
            device: "BAT0".into(),
            ..Default::default()
        };
        let displayed = ordered(
            &Snapshot::default(),
            &order,
            true,
            true,
            &[&brightness, &battery],
        );
        let promote = |key| arrange(preferences(&order), &displayed, key, "top");
        for key in ["performance_profile/", "charge/BAT0", "charge/BAT1"] {
            assert!(promote(key).is_none());
        }
        let changed = promote("display_brightness/internal").unwrap();
        assert_eq!(changed[0].key, "display_brightness/internal");
        assert_eq!(changed[1..3], preferences(&order)[1..3]);
        assert_eq!(changed[3].key, "performance_profile/");
        assert_eq!(changed[4].key, "gpu_switch/");
    }

    #[test]
    fn moving_visible_rows_preserves_slots_for_hidden_and_missing_devices() {
        let start = model(
            [
                ("performance_profile/", false),
                ("charge/BAT0", true),
                ("charge/BAT1", true),
                ("gpu_switch/", false),
            ]
            .map(|(key, hidden)| HomeItem {
                key: key.into(),
                hidden,
                ..Default::default()
            }),
        );
        let pack = Capability {
            kind: "battery_charge_limit".into(),
            device: "BAT0".into(),
            ..Default::default()
        };
        let shown = ordered(&Snapshot::default(), &start, true, true, &[&pack]);
        assert_eq!(shown.len(), 3);
        assert_eq!(shown[1].key, "gpu_switch/");
        assert!(shown[2].hidden);
        let edit = |key, action| arrange(preferences(&start), &shown, key, action);
        assert!(edit("gpu_switch/", "down").is_none());
        assert!(edit("charge/BAT0", "up").is_none());
        assert!(edit("charge/BAT1", "toggle").is_none());

        let moved = edit("gpu_switch/", "up").unwrap();
        assert_eq!(moved[0].key, "gpu_switch/");
        assert_eq!(moved[3].key, "performance_profile/");
        assert_eq!(moved[1..3], preferences(&start)[1..3]);
        let restored = arrange(moved, &shown, "", "show-all").unwrap();
        assert_eq!(restored[1].key, "charge/BAT0");
        assert!(!restored[1].hidden && restored[2].hidden);
        assert!(arrange(restored, &shown, "", "show-all").is_none());
    }
}
