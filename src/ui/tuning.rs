//! Fine tuning is still a preview. A changed thumb revokes the Apply button
//! immediately. Only the device's fresh reply can authorize the new value.
use super::{Action, App, Flyout, LevelReview, Request, Response, Words, model, view};
use crate::core::{Change, Snapshot, safety};
use serde_json::Value;
use slint::{ComponentHandle, Model, SharedString, TimerMode};
use std::{rc::Rc, time::Duration};

fn labels(kind: &str, value: i64) -> SharedString {
    if kind == "display_brightness" {
        format!("{value}%").into()
    } else {
        value.to_string().into()
    }
}

fn levels(state: &Snapshot, change: &Change) -> Option<Vec<i64>> {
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
    view::editor_levels(state, cap).filter(|v| v.len() > 1)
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
    let values = levels(reply.snapshot.as_ref()?, change)?;
    let checked = values.iter().position(|v| change.value == *v)? as i32;
    let title = |key: &str| ui.global::<Words>().invoke_title(key.into());
    let name = title(&change.kind);
    let device = change.device.as_deref()?;
    Some(LevelReview {
        title: if matches!(device, "internal" | "keyboard") {
            name
        } else {
            format!("{name} · {}", title(device)).into()
        },
        previous: labels(&change.kind, row["previous"].as_i64()?),
        labels: model(values.into_iter().map(|v| labels(&change.kind, v))),
        checked,
        selection: checked,
    })
}

impl App {
    pub(super) fn tune(self: &Rc<Self>, index: i32, settled: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        let mut levels = ui.get_levels();
        let Some(label) = levels.labels.row_data(index as usize) else {
            return;
        };
        if ui.get_busy() || self.pending.borrow().is_none() {
            return;
        }
        self.recheck.stop();
        levels.selection = index;
        let reviewed = index == levels.checked;
        let unchanged = label == levels.previous;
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
        let values = state
            .as_ref()
            .and_then(|s| levels(s, change))
            .unwrap_or_default();
        // Never interpret a slider index against a changed firmware range.
        if !values
            .iter()
            .map(|v| labels(&change.kind, *v))
            .eq(selected.labels.iter())
        {
            drop(pending);
            self.invalidate_review();
            ui.set_error("Settings changed after preview. Review the current values.".into());
            return;
        }
        let Some(value) = values.get(selected.selection as usize) else {
            return;
        };
        if ui.get_busy()
            || selected.selection == selected.checked
            || labels(&change.kind, *value) == selected.previous
        {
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
