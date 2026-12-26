//! Exiting drops the tray's in-process policies. A daemon on another
//! process, and ordinary popup dismissal, do not need this confirmation.
use super::{App, Decision, ExitWarning, Flyout};
use crate::daemon::{self, DesktopPolicy};
use std::rc::Rc;

impl App {
    pub(super) fn unsaved(&self, panel: &Flyout) -> bool {
        self.edited(panel) || panel.get_unsaved_proxy() || self.share.has_draft(panel)
    }

    pub(super) fn request_exit(self: &Rc<Self>) {
        self.exit_with(None);
    }

    pub(super) fn request_restart(self: &Rc<Self>, ui: &Flyout, reason: Decision) {
        if self.dialog() || ui.get_busy() {
            return;
        }
        if self.share.has_draft(ui) {
            ui.set_decision(reason);
        } else {
            self.accept_decision(ui, reason);
        }
    }

    pub(super) fn accept_decision(self: &Rc<Self>, ui: &Flyout, decision: Decision) {
        match decision {
            Decision::Discard => {
                self.dismiss();
                self.paint();
            }
            Decision::Update => self.install_update(ui),
            #[cfg(windows)]
            Decision::Elevate => self.elevate(ui),
            _ => {}
        }
    }

    pub(super) fn exit_with(self: &Rc<Self>, approval: Option<ExitWarning>) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.updater.replacing.get() || self.writing() || ui.get_busy() || ui.get_exporting() {
            let _ = self.show_panel(true);
            return;
        }

        let unsaved = self.unsaved(&ui);
        // Retry waits for the operation. It never consents to discard a
        // draft or stop any policies listed under the busy notice.
        let approved = approval.filter(|a| !a.busy).unwrap_or_default();
        let policy = if unsaved && !approved.draft {
            daemon::desktop_policy()
        } else {
            let consent = DesktopPolicy {
                gpu: approved.gpu,
                charging: approved.charging,
                busy: false,
            };
            match daemon::pause_desktop(consent) {
                Ok(guard) => {
                    if slint::quit_event_loop().is_ok() {
                        guard.commit();
                    }
                    return;
                }
                Err(current) => current,
            }
        };
        self.show_exit_warning(&ui, policy, unsaved);
        let _ = self.show_panel(true);
    }

    pub(super) fn show_exit_warning(&self, ui: &Flyout, policy: DesktopPolicy, unsaved: bool) {
        self.invalidate_review();
        ui.set_decision(Decision::None);
        ui.set_exit_warning(ExitWarning {
            gpu: policy.gpu,
            charging: policy.charging,
            busy: policy.busy,
            draft: unsaved,
        });
    }
}
