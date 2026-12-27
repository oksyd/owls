//! Fine tuning is still a preview. A changed thumb revokes the Apply button
//! immediately. Only the device's fresh reply can authorize the new value.
use super::{Action, App, Flyout, LevelReview, Request, Response, Words, model, review, view};
use crate::core::{Capability, Change, Snapshot, safety};
use serde_json::Value;
use slint::{ComponentHandle, Model, SharedString, TimerMode};
use std::{rc::Rc, time::Duration};

fn label(ui: &Flyout, cap: &Capability, value: i64) -> SharedString {
    let value = Value::from(value);
    if let Some(key) = view::backlight_label(cap, &value) {
        ui.global::<Words>().invoke_title(key.into())
    } else {
        view::control_text(&cap.kind, &value).into()
    }
}

fn levels(state: &Snapshot, change: &Change) -> Option<(Capability, Vec<i64>)> {
    if !matches!(
        change.kind.as_str(),
        "display_brightness" | "keyboard_backlight"
    ) {
        return None;
    }
    let op = safety::prepare_set(state, change).ok()?;
    let cap = &op.capability;
    if !cap.readable || cap.reboot || safety::manual_only(&op) {
        return None;
    }
    let values = view::editor_levels(state, cap).filter(|v| v.len() > 1)?;
    Some((op.capability, values))
}

/// Both kinds of level adjustment defer to the full review when an
/// acknowledgement or warning is required, including automation overrides.
pub(super) fn plain_row(reply: &Response) -> Option<&Value> {
    let [row] = reply.data.as_array()?.as_slice() else {
        return None;
    };
    if row["driver_cached"] == true
        || row["software_readback"] == true
        || row["command"] == true
        || row.get("confirmation").is_some()
        || row.get("override_minutes").is_some()
        || row.get("warning").is_some()
        || row.get("error").is_some()
        || row["save_all_bios"] == true
        || row.get("pwm_points").is_some()
        || row["manual_only"] == true
        || row["reboot"] == true
    {
        return None;
    }
    Some(row)
}

pub(super) fn preview(ui: &Flyout, confirm: &Request, reply: &Response) -> Option<LevelReview> {
    let Action::Set { change } = &confirm.action else {
        return None;
    };
    if !ui.get_editor().is_empty() {
        return None;
    }
    let row = plain_row(reply)?;
    let (cap, values) = levels(reply.snapshot.as_ref()?, change)?;
    let checked = values.iter().position(|v| change.value == *v)? as i32;
    let previous = row["previous"].as_i64()?;
    let current = values
        .iter()
        .position(|&v| v == previous)
        .map_or(-1, |i| i as i32);
    let title = |key: &str| ui.global::<Words>().invoke_title(key.into());
    let name = title(&change.kind);
    let device = change.device.as_deref()?;
    Some(LevelReview {
        title: if matches!(device, "internal" | "keyboard") {
            name
        } else {
            format!("{name} · {}", title(device)).into()
        },
        previous: label(ui, &cap, previous),
        current,
        values: model(values.iter().map(|&v| v as f32)),
        labels: model(values.into_iter().map(|v| label(ui, &cap, v))),
        checked,
        selection: checked,
    })
}

impl App {
    pub(super) fn tune(self: &Rc<Self>, index: i32, settled: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        let mut levels = ui.get_levels();
        if index as usize >= levels.values.row_count()
            || ui.get_busy()
            || self.pending.borrow().is_none()
        {
            return;
        }
        self.recheck.stop();
        levels.selection = index;
        let reviewed = index == levels.checked;
        let unchanged = index == levels.current;
        ui.set_levels(levels);
        ui.set_confirmable(reviewed && !unchanged);
        if !settled || reviewed || unchanged {
            return;
        }
        let app = Rc::downgrade(self);
        self.recheck.start(
            TimerMode::SingleShot,
            Duration::from_millis(220),
            move || {
                if let Some(app) = app.upgrade() {
                    app.recheck_level();
                }
            },
        );
    }

    pub(super) fn recheck_level(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let selected = ui.get_levels();
        let pending = self.pending.borrow();
        let Some(Request {
            action: Action::Set { change },
            ..
        }) = pending.as_ref()
        else {
            return;
        };
        let state = self.snapshot.borrow();
        // Never interpret a slider index against a changed firmware range.
        let current = state.as_ref().and_then(|s| levels(s, change));
        let Some((cap, values)) = current.filter(|(cap, values)| {
            values.iter().map(|&v| v as f32).eq(selected.values.iter())
                && values
                    .iter()
                    .map(|&v| label(&ui, cap, v))
                    .eq(selected.labels.iter())
        }) else {
            drop(pending);
            self.invalidate_review();
            ui.set_error(review::STALE.into());
            return;
        };
        let Some(value) = values.get(selected.selection as usize) else {
            return;
        };
        if ui.get_busy() || selected.selection == selected.checked || cap.current == *value {
            return;
        }
        let mut request = Request::new(Action::Set {
            change: Change {
                value: (*value).into(),
                ..change.clone()
            },
        });
        request.dry_run = true;
        self.send(request);
    }
}
