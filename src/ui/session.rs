//! Keep live observations, editable input and one-shot approvals separate.
use super::{
    Action, App, Flyout, History, Request, Response, Snapshot, review,
    state::{self, Transition},
    view,
};
use slint::{ComponentHandle, Model};

impl App {
    fn disconnect(&self, ui: &Flyout, message: &str) {
        ui.set_connection_error(message.into());
        self.snapshot.take();
        self.invalidate_review();
        self.queued.take();
        ui.set_device("".into());
        ui.set_online(false);
        ui.set_local(false);
        ui.set_timestamp("".into());
        ui.set_rows(Default::default());
        ui.set_selected_rows(Default::default());
        ui.set_data(Default::default());
        ui.set_can_inspect(false);
        ui.set_can_elevate_controls(false);
        ui.set_readings(Default::default());
        ui.set_board(Default::default());
        ui.set_instruments(Default::default());
        ui.set_packs(Default::default());
        ui.set_lights(Default::default());
        ui.set_graph(Default::default());
        if let Some(tray) = self.tray.as_ref().and_then(slint::Weak::upgrade) {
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
            self.invalidate_review();
            self.queued.take();
        }
        if transition == Transition::Machine {
            self.history.replace(History::default());
            ui.set_showing_result(false);
            ui.set_last_change(Default::default());
            self.share.clear(ui);
            ui.set_target(Default::default());
            self.trail.borrow_mut().clear();
            self.dismiss();
            self.unread_success.take();
            ui.set_message("".into());
            ui.set_error("".into());
        } else if invalid {
            self.invalidate_review();
            self.queued.take();
            let message = "Settings changed after preview. Review the current values.";
            if self.editing.borrow().is_some() {
                ui.set_validation_error(message.into());
            } else {
                ui.set_error(message.into());
            }
        }
        transition
    }

    pub(super) fn receive(&self, request: Request, mut response: Response) {
        let Some(ui) = self.ui.upgrade() else { return };
        let poll = matches!(request.action, Action::Status);
        let sample = poll || matches!(request.action, Action::Probe);
        ui.set_busy(self.updater.replacing.get());
        let transition = if let Some(s) = response.snapshot.as_ref() {
            self.observe_session(&ui, s, sample)
        } else {
            if sample || matches!(response.code, 5 | 8 | 9 | 12) {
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
            ui.set_error("Settings changed after preview. Review the current values.".into());
        } else if !poll && (!sample || response.success) {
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
            if let Some(tray) = self.tray.as_ref().and_then(slint::Weak::upgrade) {
                view::quick::render_tray(&tray, &ui, &next);
            }
            if sample && ui.window().is_visible() && !ui.window().is_minimized() {
                self.history.borrow_mut().push(&next);
            }
            self.snapshot.replace(Some(next));
        }
        if ui.window().is_visible() && !ui.window().is_minimized() {
            self.paint();
        }
    }

    fn present(&self, ui: &Flyout, request: &Request, response: &Response) {
        if request.dry_run && ui.get_levels().labels.row_count() > 0 {
            self.invalidate_review();
        }
        // A receipt describes a finished attempt and cannot yield a new
        // confirmation, even when a service returned only a partial batch.
        if request.confirmed && !request.dry_run && request.action.controls_hardware() {
            let report = super::receipt::report(&request.action, response);
            let attention = !response.success
                || report.status == "changed_review"
                || response.outcome().is_pending();
            if attention {
                self.invalidate_review();
                ui.set_message("".into());
                ui.set_error("".into());
            } else if ui.get_undo_change().kind.is_empty() {
                self.notify_success(ui, &report.status);
            }
            ui.set_last_change(report);
            ui.set_showing_result(attention);
            return;
        }
        let gpu_change = matches!(&request.action, Action::Set { change } | Action::FirmwareGraphics { change } if change.kind == "gpu_switch");
        if !response.success {
            ui.set_message("".into());
            ui.set_error(response.message.as_str().into());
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
                        Action::ProfileShow { .. }
                            | Action::CurveShow { .. }
                            | Action::GpuProcesses
                    ))
        {
            if self.continue_level(ui, request, response) {
                return;
            }
            let pending = review::show(ui, request, response);
            if let Some(confirm) = &pending {
                ui.set_levels(super::tuning::preview(ui, confirm, response).unwrap_or_default());
            }
            self.pending.replace(pending);
        } else if response.success {
            self.notify_success(ui, &response.message);
        }
    }
}
