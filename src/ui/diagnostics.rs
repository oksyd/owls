//! A diagnostic can link to a control, but never carries a write request.
use super::{Flyout, Snapshot, refresh};
use crate::core::{
    control::Control,
    guidance::{self, Access, Reason},
};
use slint::{ComponentHandle, Model, SharedString};
use std::collections::BTreeMap;

use super::super::{DiagnosticGroup, Tool, directory};

/// Point to pages that the current device can actually use. Do not advertise
/// a permission prompt as a fix for unsupported hardware or a missing driver.
pub(super) fn entry_points(ui: &Flyout, state: &Snapshot, pages: &[&str]) {
    let empty = ui.get_home_items().row_count() == 0;
    let elevate = ui.get_can_elevate_controls();
    let mut locked = Vec::new();
    let mut available = Vec::new();
    if empty || elevate || ui.get_local() && ui.get_can_start_service() {
        for cap in &state.capabilities {
            let Some(page) = directory::destination(cap, pages) else {
                continue;
            };
            if page == "diagnostics" {
                continue;
            }
            match guidance::inspect(state, cap, elevate) {
                Access::Blocked(Reason::Authorize) if elevate => locked.push(page),
                Access::Blocked(Reason::StartService) if !elevate => locked.push(page),
                Access::Writable | Access::Command if empty => available.push(page),
                _ => {}
            }
        }
    }
    // Group devices by destination and keep the same order as All tools.
    let words = ui.global::<super::super::Words>();
    let labels: Vec<_> = pages
        .iter()
        .filter(|p| locked.contains(p))
        .map(|&p| words.invoke_title(p.into()).to_string())
        .collect();
    ui.set_access_targets(labels.join(" · ").into());
    let links = pages
        .iter()
        .filter(|p| available.contains(p))
        .map(|&p| SharedString::from(p))
        .collect();
    ui.set_control_pages(refresh(ui.get_control_pages(), links));
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Issue(Reason),
    Adjustable,
    Command,
    ReadOnly,
    Unsupported,
}

impl Group {
    fn title(&self) -> &'static str {
        match self {
            Self::Issue(reason) => reason.message(),
            Self::Adjustable => "adjustable",
            Self::Command => "command",
            Self::ReadOnly => "read_only",
            Self::Unsupported => "unsupported",
        }
    }
}

pub(super) fn render(ui: &Flyout, state: &Snapshot, pages: &[&str]) {
    let mut groups = BTreeMap::<Group, Vec<Tool>>::new();
    for (cap, tool) in directory::channels(ui, state, pages) {
        let group = match guidance::inspect(state, cap, ui.get_can_elevate_controls()) {
            Access::Blocked(Reason::Unsupported) => Group::Unsupported,
            Access::Blocked(reason) => Group::Issue(reason),
            _ if !Control::supports(&cap.kind) => continue,
            Access::Writable => Group::Adjustable,
            Access::Command => Group::Command,
            Access::ReadOnly => Group::ReadOnly,
        };
        groups.entry(group).or_default().push(tool);
    }
    let previous = ui.get_guidance();
    let mut sections = Vec::new();
    if !groups.contains_key(&Group::Adjustable) && !groups.contains_key(&Group::Command) {
        sections.push(DiagnosticGroup {
            name: "no_controls".into(),
            ..Default::default()
        });
    }
    for (group, mut items) in groups {
        items.sort_by(|a, b| a.title.as_str().cmp(b.title.as_str()));
        items.dedup();
        let name = group.title();
        // Preserve a disclosure across polls and a round-trip to its control.
        // A newly affected device must not be hidden by an old dismissal.
        let issue = matches!(group, Group::Issue(_));
        if let Some(old) = previous.iter().find(|g| g.name == name)
            && old.items.iter().eq(items.iter().cloned())
        {
            sections.push(old);
            continue;
        }
        sections.push(DiagnosticGroup {
            name: name.into(),
            issue,
            expanded: issue,
            items: super::model(items),
        });
    }
    ui.set_guidance(refresh(previous, sections));
}
