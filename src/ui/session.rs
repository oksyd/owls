//! Keep live observations, editable input and one-shot approvals separate.
use super::{
    Action, Activity, App, Flyout, History, Request, Response, ResultView, Snapshot, Target,
    review,
    state::{self, Transition},
    view,
};
use slint::Model;

// Follow the item the user opened. Saving a profile under a different
// name creates a copy, so the original link still points to the right item.
fn edited_target(mut target: Target, action: &Action) -> Option<Target> {
    match (target.kind.as_str(), action) {
        (
            "rule",
            Action::RuleSave {
                previous: Some(name),
                rule,
                ..
            },
        ) if target.device == name.as_str() && rule.name != *name => {
            target.device = rule.name.as_str().into();
            Some(target)
        }
        ("rule", Action::RuleDelete { name, .. }) | ("profile", Action::ProfileDelete { name })
            if target.device == name.as_str() =>
        {
            Some(Target::default())
        }
        _ => None,
    }
}

impl App {
    fn action_error(&self, ui: &Flyout, message: &str) {
        if self.editing.borrow().is_some() {
            ui.set_validation_error(message.into());
        } else {
            ui.set_error(message.into());
        }
    }

    fn disconnect(&self, ui: &Flyout, message: &str) {
        if ui.get_online()
            && ui.get_device_page()
            && ui.get_resume_offset() <= 0.
            && !ui.get_page_unavailable()
        {
            ui.set_resume_offset(ui.get_scroll_offset());
        }
        ui.set_connection_error(message.into());
        ui.set_level_draft(Default::default());
        self.snapshot.take();
        self.invalidate_review();
        // A user can click Retry while a background poll is failing. A
        // fresh probe is independent of the disconnected controller.
        if !self
            .queued
            .borrow()
            .as_ref()
            .is_some_and(|r| matches!(r.action, Action::Probe))
        {
            self.queued.take();
        }
        view::clear_details(ui);
        ui.set_page_unavailable(false);
        ui.set_device("".into());
        if ui.get_online() {
            self.history.borrow_mut().interrupt();
            ui.set_tools(Default::default());
            ui.set_control_pages(Default::default());
            ui.set_access_targets("".into());
        }
        ui.set_online(false);
        ui.set_local(false);
        ui.set_timestamp("".into());
        ui.set_home_items(Default::default());
        ui.set_home_visible(Default::default());
        ui.set_picker(Default::default());
        ui.set_control_targets(Default::default());
        ui.set_guidance(Default::default());
        ui.set_data(Default::default());
        ui.set_can_inspect(false);
        ui.set_can_elevate_controls(false);
        if let Some(tray) = self.tray.borrow().as_ref() {
            tray.set_local(false);
            tray.set_summary("".into());
            tray.set_shortcuts(Default::default());
        }
    }

    fn observe_session(&self, ui: &Flyout, s: &Snapshot, sample: bool) -> Transition {
        ui.set_connection_error("".into());
        #[cfg(windows)]
        ui.set_can_elevate_controls(crate::client::laptop::can_elevate(s));
        let transition = self.inventory.borrow_mut().bind(s);
        if s.service != "local" || transition == Transition::Machine {
            ui.set_service_error("".into());
        }
        let stale = |request: &Request| {
            transition != Transition::Stable
                || sample
                    && self
                        .snapshot
                        .borrow()
                        .as_ref()
                        .is_some_and(|previous| state::stale(request, previous, s))
        };
        let invalid = self.pending.borrow().as_ref().is_some_and(stale)
            || self.queued.borrow().as_ref().is_some_and(stale);
        if transition != Transition::Stable {
            // Never project data or forward queued actions across controllers.
            self.snapshot.take();
            self.history.replace(History::default());
            ui.set_level_draft(Default::default());
            self.invalidate_review();
            self.queued.take();
        }
        if transition == Transition::Machine {
            ui.set_result_view(ResultView::Closed);
            ui.set_changes(Default::default());
            if let Some(tray) = self.tray.borrow().as_ref() {
                tray.set_has_result(false);
            }
            self.share.clear(ui);
            ui.set_target(Default::default());
            if ui.get_device_page() {
                ui.set_page("overview".into());
                ui.invoke_reset_home();
            }
            self.trail.borrow_mut().clear();
            self.dismiss();
            self.unread_success.take();
            ui.set_message("".into());
            ui.set_error("".into());
        } else if invalid {
            self.invalidate_review();
            self.queued.take();
            self.action_error(ui, review::STALE);
        }
        transition
    }

    pub(super) fn receive(&self, request: Request, mut response: Response) {
        let Some(ui) = self.ui.upgrade() else { return };
        let poll = matches!(request.action, Action::Status);
        let sample = poll || matches!(request.action, Action::Probe);
        let disconnected =
            response.snapshot.is_none() && (sample || matches!(response.code, 5 | 8 | 9 | 12));
        if !self.updater.replacing.get() {
            ui.set_activity(Activity::Idle);
        }
        let transition = if let Some(s) = response.snapshot.as_ref() {
            self.observe_session(&ui, s, sample)
        } else {
            if disconnected {
                self.disconnect(&ui, &response.message);
            }
            Transition::Stable
        };
        self.observe_levels(&ui, &request, &response, transition);
        // A read started on a different controller must not reopen an editor
        // or mint a fresh confirmation from its late reply.
        if transition != Transition::Stable && super::flyout::cancel_on_hide(&request)
            || transition == Transition::Machine && request.confirmed
        {
            self.action_error(&ui, review::STALE);
        } else if !poll && (!disconnected || request.confirmed) {
            // A failed read belongs to the offline view until reconnection.
            // A submitted write still needs its own outcome.
            self.present(&ui, &request, &response);
        }
        // Reviews above must inspect the original reply. Inventory rows and
        // telemetry gaps exist only in the projection used for presentation.
        if let Some(mut next) = response.snapshot.take() {
            if let Some(previous) = self.snapshot.borrow().as_ref() {
                self.inventory
                    .borrow_mut()
                    .observe(previous, &mut next, &request.action);
            }
            if response.success
                && (matches!(request.action, Action::Probe)
                    || self.snapshot.borrow().is_none()
                    || transition != Transition::Stable)
            {
                self.share.recapture(&next);
            }
            if let Some(tray) = self.tray.borrow().as_ref() {
                view::quick::render_tray(tray, &ui, &next);
            }
            if sample && self.panel_visible() {
                self.history.borrow_mut().push(&next);
            }
            self.snapshot.replace(Some(next));
        }
        if self.panel_visible() {
            self.paint();
        }
    }

    fn present(&self, ui: &Flyout, request: &Request, response: &Response) {
        if matches!(request.action, Action::GpuProcesses) {
            if ui.get_online() {
                let cached = self.snapshot.borrow();
                let state = response.snapshot.as_ref().or(cached.as_ref());
                ui.set_gpu_clients(super::processes::report(state, response));
            }
            return;
        }
        if request.dry_run && ui.get_levels().labels.row_count() > 0 {
            self.invalidate_review();
        }
        if request.confirmed
            && (response.success || response.outcome().is_pending())
            && self.editing.borrow().is_some()
        {
            self.dismiss();
        }
        // A receipt describes a finished attempt and cannot yield a new
        // confirmation, even when a service returned only a partial batch.
        if request.confirmed && !request.dry_run && request.action.controls_hardware() {
            let report = super::receipt::report(&request.action, response);
            let attention = report.needs_attention(response);
            if attention {
                self.invalidate_review();
                ui.set_message("".into());
                ui.set_error("".into());
            } else if ui.get_undo_change().kind.is_empty()
                || !self.panel_visible()
                || self.panel_state.get() == super::flyout::PanelState::DismissWhenIdle
            {
                self.notify_success(ui, &report.status);
            }
            super::receipt::record(ui, report);
            if let Some(tray) = self.tray.borrow().as_ref() {
                tray.set_has_result(true);
            }
            ui.set_result_view(if attention {
                ResultView::Attention
            } else {
                ResultView::Closed
            });
            return;
        }
        let gpu_change = matches!(&request.action, Action::Set { change } | Action::FirmwareGraphics { change } if change.kind == "gpu_switch");
        if !response.success {
            ui.set_message("".into());
            self.action_error(ui, &response.message);
        }
        if let Action::ProfileShow { name } = &request.action
            && response.success
            && let Some(s) = response.snapshot.as_ref()
            && s.automation.config_revision != 0
        {
            match response
                .data
                .as_str()
                .and_then(|toml| crate::core::profile::Profile::parse(toml).ok())
            {
                Some(profile) if profile.name == *name => self.profile_editor(ui, s, Some(profile)),
                _ => ui.set_error("profile_stale".into()),
            }
        } else if gpu_change
            || response.success
                && (request.dry_run
                    || matches!(
                        request.action,
                        Action::ProfileShow { .. } | Action::CurveShow { .. }
                    ))
        {
            if self.continue_level(ui, request, response) {
                return;
            }
            let pending = review::show(ui, request, response);
            if let Some(confirm) = &pending
                && let Some(levels) = super::tuning::preview(ui, confirm, response)
            {
                ui.set_confirmable(levels.checked != levels.current);
                ui.set_levels(levels);
            }
            self.pending.replace(pending);
        } else if response.success {
            if request.confirmed
                && let Some(target) = edited_target(ui.get_target(), &request.action)
            {
                ui.set_target(target);
            }
            self.notify_success(ui, &response.message);
        }
    }
}

#[test]
fn linked_rules_follow_renames_and_only_the_deleted_target_is_cleared() {
    use crate::core::policy::{Rule, Trigger};
    let target = |kind: &str| Target {
        kind: kind.into(),
        device: "Office".into(),
    };
    let rename = Action::RuleSave {
        previous: Some("Office".into()),
        revision: 1,
        rule: Rule {
            name: "Work".into(),
            disabled: false,
            event: Trigger::AcConnected,
            profile: "Office".into(),
            threshold: None,
            restore_threshold: None,
            duration_ms: None,
            cooldown_ms: None,
        },
    };
    let renamed = edited_target(target("rule"), &rename).unwrap();
    assert_eq!(renamed.device, "Work");
    assert!(edited_target(target("profile"), &rename).is_none());
    let remove = Action::RuleDelete {
        name: "Office".into(),
        revision: 2,
    };
    assert!(edited_target(renamed, &remove).is_none());
    assert_eq!(
        edited_target(target("rule"), &remove),
        Some(Target::default())
    );
    let remove = Action::ProfileDelete {
        name: "Office".into(),
    };
    assert!(edited_target(target("rule"), &remove).is_none());
    assert_eq!(
        edited_target(target("profile"), &remove),
        Some(Target::default())
    );
}
