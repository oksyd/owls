//! Group controls by the action that can restore them. Raw per-device
//! information is still available in the expandable technical list.
use std::collections::{BTreeMap, BTreeSet};

use super::{Flyout, Snapshot, Words, refresh_rows, row};
use crate::core::{
    control::Control,
    guidance::{self, Access, Reason},
};
use slint::ComponentHandle;

pub(super) fn render(ui: &Flyout, state: &Snapshot) {
    let title = |key: &str| ui.global::<Words>().invoke_title(key.into());
    let mut adjustable = BTreeSet::new();
    let mut commands = BTreeSet::new();
    let mut read_only = BTreeSet::new();
    let mut reasons = BTreeMap::<Reason, BTreeSet<String>>::new();
    let mut counts = BTreeMap::new();
    for cap in &state.capabilities {
        *counts.entry(&cap.kind).or_insert(0) += 1;
    }
    for cap in &state.capabilities {
        let group = match guidance::inspect(state, cap, ui.get_can_elevate_controls()) {
            Access::Blocked(reason) => reasons.entry(reason).or_default(),
            _ if !Control::supports(&cap.kind) => continue,
            Access::Writable => &mut adjustable,
            Access::Command => &mut commands,
            Access::ReadOnly => &mut read_only,
        };
        let mut name = title(if cap.id == "windows.power_scheme" {
            &cap.id
        } else {
            &cap.kind
        })
        .to_string();
        if counts[&cap.kind] > 1 && !cap.device.is_empty() {
            name.push_str(&format!(" ({})", title(&cap.device)));
        }
        group.insert(name);
    }
    let mut groups = Vec::new();
    if adjustable.is_empty() && commands.is_empty() {
        groups.push(row("no_controls", "", ""));
    }
    for (name, items) in reasons
        .into_iter()
        .map(|(reason, names)| (reason.message(), names))
        .chain([
            ("adjustable", adjustable),
            ("command", commands),
            ("read_only", read_only),
        ])
    {
        if !items.is_empty() {
            groups.push(row(
                name,
                &items.into_iter().collect::<Vec<_>>().join("  ·  "),
                "",
            ));
        }
    }
    ui.set_guidance(refresh_rows(ui.get_guidance(), groups));
}
