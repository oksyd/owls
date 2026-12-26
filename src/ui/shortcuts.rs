//! Home preferences only store stable control identities. Never persist a
//! hardware value, menu index, or serialized request as a shortcut.
use super::{Flyout, HomeItem, Row, model, refresh};
use serde::{Deserialize, Serialize};
use slint::{Model, ModelRc};
use std::collections::HashMap;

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

fn item(kind: &str, device: &str, index: usize) -> HomeItem {
    // The same pack can switch between a single limit and a threshold pair.
    let channel = match kind {
        "battery_charge_threshold" | "battery_charge_limit" => "charge",
        _ => kind,
    };
    HomeItem {
        key: format!("{channel}/{device}").into(),
        kind: kind.into(),
        device: device.into(),
        index: index as i32,
        ..Default::default()
    }
}

pub(super) fn project(ui: &Flyout, mode: &Row, graphics: bool, rows: &ModelRc<Row>) -> bool {
    let mut items = Vec::new();
    if !mode.name.is_empty() {
        items.push(item("performance_profile", "", 0));
    }
    if graphics {
        items.push(item("gpu_switch", "", 0));
    }
    let mut counts = HashMap::new();
    for (index, row) in rows.iter().enumerate() {
        let entry = item(&row.name, &row.detail, index);
        *counts.entry(row.name).or_insert(0) += 1;
        items.push(entry);
    }
    let preferences: HashMap<_, _> = ui
        .get_home_order()
        .iter()
        .enumerate()
        .map(|(position, p)| (p.key, (position, p.hidden)))
        .collect();
    for item in &mut items {
        item.multiple = counts.get(&item.kind).is_some_and(|&count| count > 1);
        item.hidden = preferences
            .get(&item.key)
            .is_some_and(|&(_, hidden)| hidden);
    }
    items.sort_by_key(|item| {
        preferences
            .get(&item.key)
            .map_or(usize::MAX, |&(position, _)| position)
    });
    let visible: Vec<_> = items.iter().filter(|i| !i.hidden).cloned().collect();
    let empty = visible.is_empty();
    ui.set_home_items(refresh(ui.get_home_items(), items));
    ui.set_home_visible(refresh(ui.get_home_visible(), visible));
    empty
}

pub(crate) fn install(ui: &Flyout, saved: &[Shortcut]) {
    ui.set_home_order(model(saved.iter().map(HomeItem::from)));
}

/// Keep absent devices in their slots. A momentary disconnect must not
/// erase a preference or redirect an edit to a different battery or header.
pub(crate) fn edit(ui: &Flyout, key: &str, action: &str) -> Option<Vec<Shortcut>> {
    if action == "reset" {
        return Some(Vec::new());
    }
    let devices: Vec<_> = ui.get_home_items().iter().collect();
    let active = devices.iter().position(|item| item.key == key)?;
    let mut saved: Vec<_> = ui
        .get_home_order()
        .iter()
        .map(|i| Shortcut {
            key: i.key.to_string(),
            hidden: i.hidden,
        })
        .collect();
    for item in &devices {
        if !saved.iter().any(|p| p.key == item.key.as_str()) {
            saved.push(Shortcut {
                key: item.key.to_string(),
                hidden: false,
            });
        }
    }
    let index = saved.iter().position(|p| p.key == key)?;
    match action {
        "toggle" => saved[index].hidden = !saved[index].hidden,
        "up" | "down" => {
            let neighbor = if action == "up" {
                active.checked_sub(1)?
            } else {
                active + 1
            };
            let other = &devices.get(neighbor)?.key;
            let destination = saved.iter().position(|p| p.key == other.as_str())?;
            saved.swap(index, destination);
        }
        _ => return None,
    }
    Some(saved)
}
