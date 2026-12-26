//! User-initiated updates stay in the unprivileged tray process.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use slint::{ComponentHandle, Timer, TimerMode};
use tokio::{
    sync::watch,
    task::{AbortHandle, Id},
};

use super::{App, Flyout, Settings};

mod install;
mod release;

pub(super) use install::replacement;
use release::Check;
pub(super) use release::validate_proxy;

pub(super) fn acknowledge_startup() {
    install::acknowledge_startup();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Automatic,
    Check,
    Download,
}

enum Progress {
    Downloading(i32),
    Preparing,
}

enum Outcome {
    Checked(Check),
    Prepared(install::Prepared),
}

#[derive(Default)]
pub(super) struct Updater {
    pub(super) replacing: Cell<bool>,
    daily: Timer,
    // Downloads borrow a copy of the pinned descriptor, including on retries.
    result: RefCell<Option<Check>>,
    active: RefCell<Option<(Action, AbortHandle)>>,
}

impl Updater {
    fn running(&self) -> bool {
        self.replacing.get() || self.active.borrow().is_some()
    }

    fn current(&self, id: Id) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|(_, task)| task.id() == id)
    }

    fn cancel(&self) -> bool {
        let Some((_, task)) = self.active.take() else {
            return false;
        };
        task.abort();
        true
    }

    fn finish(&self, id: Id) -> Option<Action> {
        // Compare task identities even if a canceled request already completed
        // on the runtime, or the user changed the proxy back to its old value.
        self.active
            .borrow_mut()
            .take_if(|(_, task)| task.id() == id)
            .map(|(action, _)| action)
    }

    fn reset_settings(&self, proxy_changed: bool, stop_daily: bool) -> bool {
        if proxy_changed {
            self.cancel();
            self.result.take();
            return true;
        }
        let automatic = matches!(*self.active.borrow(), Some((Action::Automatic, _)));
        stop_daily && automatic && self.cancel()
    }

    fn failure(&self, action: Action, code: &'static str) -> &'static str {
        if action == Action::Download {
            return code;
        }
        // A temporary background connection failure cannot revoke an existing
        // release. Invalid release data still requires a fresh check.
        if action == Action::Automatic
            && matches!(code, "network" | "rate_limit")
            && matches!(*self.result.borrow(), Some(Check::New { .. }))
        {
            return "";
        }
        self.result.take();
        code
    }

    fn binary(&self) -> Option<release::Binary> {
        match self.result.borrow().as_ref() {
            Some(Check::New { binary, .. }) => binary.clone(),
            _ => None,
        }
    }

    fn display(&self, ui: &Flyout, error: &str) {
        let result = self.result.borrow();
        let (state, version, notes, sha) = match result.as_ref() {
            Some(Check::New {
                version,
                notes,
                binary,
            }) => (
                if binary.is_some() {
                    "available"
                } else {
                    "managed"
                },
                version.as_str(),
                notes.as_str(),
                binary.as_ref().map_or("", |file| file.sha.as_str()),
            ),
            Some(Check::Current) => ("current", "", "", ""),
            Some(Check::Unavailable) => ("unavailable", "", "", ""),
            None if !error.is_empty() => ("error", "", "", ""),
            None => ("idle", "", "", ""),
        };
        ui.set_update_version(version.into());
        ui.set_update_notes(notes.into());
        ui.set_update_sha(sha.into());
        ui.set_update_progress(0);
        ui.set_update_error(error.into());
        ui.set_update_state(state.into());
    }
}

fn restart_blocker(policy: crate::daemon::DesktopPolicy) -> &'static str {
    match (policy.charging, policy.gpu) {
        (true, true) => "policy",
        (true, false) => "charging",
        (false, true) => "graphics",
        _ => "busy",
    }
}

pub(super) fn bind(app: &Rc<App>, ui: &Flyout) {
    // Graviola requires CPU instructions that some older PCs and VMs lack.
    // Keep the release page accessible without starting the network client.
    let supported = graviola::util::is_cpu_supported();
    let a = app.clone();
    ui.on_update_action(move |action| {
        let Some(ui) = a.ui.upgrade() else { return };
        if action == "cancel" {
            if a.updater.cancel() {
                a.updater.display(&ui, "");
            }
            return;
        }
        if a.updater.running() || a.dialog() {
            return;
        }
        match action.as_str() {
            "check" if supported => a.start_update(Action::Check),
            "install" if supported => a.start_update(Action::Download),
            "release" => {
                let panel = ui.as_weak();
                // Some xdg-open implementations wait until the browser exits.
                std::thread::spawn(move || {
                    if install::open_release().is_err() {
                        let _ = panel.upgrade_in_event_loop(|ui| {
                            if matches!(
                                ui.get_update_state().as_str(),
                                "available" | "managed" | "manual" | "error"
                            ) {
                                ui.set_update_error("browser".into());
                            }
                        });
                    }
                });
            }
            _ => (),
        }
    });
    if supported {
        app.update_schedule();
    } else {
        ui.set_update_state("manual".into());
    }
}

impl App {
    pub(super) fn update_settings(self: &Rc<Self>, ui: &Flyout, previous: Settings, key: &str) {
        if !graviola::util::is_cpu_supported() || self.updater.replacing.get() {
            return;
        }
        let config = self.config.borrow();
        let daily_changed = config.privacy.check_updates != previous.privacy.check_updates;
        if self.updater.reset_settings(
            config.network.http_proxy != previous.network.http_proxy,
            daily_changed && !config.privacy.check_updates,
        ) {
            self.updater.display(ui, "");
        } else if matches!(key, "http_proxy" | "check_updates")
            && matches!(ui.get_update_error().as_str(), "proxy" | "config")
        {
            ui.set_update_error("".into());
        }
        if daily_changed {
            self.update_schedule();
        }
    }

    fn update_schedule(self: &Rc<Self>) {
        self.updater.daily.stop();
        if !self.config.borrow().privacy.check_updates {
            return;
        }
        let weak = Rc::downgrade(self);
        self.updater
            .daily
            .start(TimerMode::Repeated, Duration::from_secs(86400), move || {
                if let Some(app) = weak.upgrade() {
                    app.start_update(Action::Automatic);
                }
            });
        self.start_update(Action::Automatic);
    }

    fn can_restart(&self, ui: &Flyout) -> bool {
        !ui.get_busy()
            && !ui.get_exporting()
            && !self.dialog()
            && !self.writing()
            && self.queued.borrow().is_none()
            && !self.unsaved(ui)
    }

    fn start_update(self: &Rc<Self>, action: Action) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.updater.running() || ui.get_unsaved_proxy() {
            return;
        }
        if action == Action::Automatic
            && (!self.config.borrow().privacy.check_updates
                || self.dialog()
                || (ui.window().is_visible()
                    && ui.get_page() == "updates"
                    && matches!(*self.updater.result.borrow(), Some(Check::New { .. }))))
        {
            return;
        }
        let binary = if action == Action::Download {
            let policy = crate::daemon::desktop_policy();
            if policy.active() {
                ui.set_update_error(restart_blocker(policy).into());
                return;
            }
            if !self.can_restart(&ui) {
                ui.set_update_error("busy".into());
                return;
            }
            let Some(file) = self.updater.binary() else {
                return;
            };
            Some(file)
        } else {
            None
        };

        ui.set_update_error("".into());
        ui.set_update_progress(0);
        ui.set_update_state(
            if binary.is_some() {
                "downloading"
            } else {
                "checking"
            }
            .into(),
        );
        let proxy = self.config.borrow().network.http_proxy.clone();
        let (tx, mut progress) = watch::channel(Progress::Downloading(0));
        let job = self.runtime.spawn(async move {
            let Some(binary) = binary else {
                return release::check(proxy).await.map(Outcome::Checked);
            };
            let file = release::download(proxy, binary, |percent| {
                let _ = tx.send(Progress::Downloading(percent));
            })
            .await?;
            let _ = tx.send(Progress::Preparing);
            tokio::task::spawn_blocking(move || install::prepare(file))
                .await
                .map_err(|_| "install")?
                .map(Outcome::Prepared)
                .map_err(|_| "install")
        });
        let id = job.id();
        self.updater
            .active
            .replace(Some((action, job.abort_handle())));
        let app = self.clone();
        if slint::spawn_local(async move {
            while progress.changed().await.is_ok() {
                if !app.updater.current(id) {
                    return;
                }
                let Some(ui) = app.ui.upgrade() else { return };
                match *progress.borrow_and_update() {
                    Progress::Downloading(percent) => ui.set_update_progress(percent),
                    Progress::Preparing => ui.set_update_state("preparing".into()),
                }
            }
            let outcome = job.await.unwrap_or(Err("network"));
            let Some(action) = app.updater.finish(id) else {
                return;
            };
            let Some(ui) = app.ui.upgrade() else { return };
            match outcome {
                Ok(Outcome::Prepared(update)) => app.commit_update(&ui, update).await,
                Ok(Outcome::Checked(check)) => {
                    app.updater.result.replace(Some(check));
                    app.updater.display(&ui, "");
                }
                Err(code) => app.updater.display(&ui, app.updater.failure(action, code)),
            }
        })
        .is_err()
        {
            self.updater.cancel();
            self.updater.display(&ui, "network");
        }
    }

    async fn commit_update(self: &Rc<Self>, ui: &Flyout, update: install::Prepared) {
        // Nothing irreversible happens until this final check on the live UI.
        // Once replacement starts, keep the panel alive until commit or rollback.
        if !self.can_restart(ui) {
            self.updater.display(ui, "busy");
            return;
        }
        let guard = match crate::daemon::pause_desktop(Default::default()) {
            Ok(guard) => guard,
            Err(policy) => {
                self.updater.display(ui, restart_blocker(policy));
                return;
            }
        };
        self.updater.replacing.set(true);
        ui.set_busy(true);
        ui.set_update_state("installing".into());
        if matches!(
            self.runtime.spawn_blocking(move || update.apply()).await,
            Ok(Ok(()))
        ) {
            guard.commit();
            let _ = slint::quit_event_loop();
        } else {
            self.updater.replacing.set(false);
            ui.set_busy(false);
            self.schedule();
            self.updater.display(ui, "install");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::pending;

    #[tokio::test]
    async fn stale_progress_and_completion_cannot_replace_a_new_job() {
        let updater = Updater::default();
        let first = tokio::spawn(async {});
        let old = first.id();
        updater
            .active
            .replace(Some((Action::Download, first.abort_handle())));
        // The old worker completed before its callback reached the event loop.
        first.await.unwrap();
        assert!(updater.cancel());
        let retry = tokio::spawn(pending::<()>());
        updater
            .active
            .replace(Some((Action::Download, retry.abort_handle())));
        assert!(!updater.current(old));
        assert!(updater.finish(old).is_none());
        assert!(updater.current(retry.id()));
        assert!(updater.cancel());
        assert!(retry.await.unwrap_err().is_cancelled());
        assert!(!updater.running());
    }

    #[tokio::test]
    async fn turning_off_daily_checks_cancels_only_the_automatic_request() {
        for action in [Action::Automatic, Action::Check, Action::Download] {
            let updater = Updater::default();
            let job = tokio::spawn(pending::<()>());
            updater.active.replace(Some((action, job.abort_handle())));
            updater.result.replace(Some(Check::Current));
            assert_eq!(
                updater.reset_settings(false, true),
                action == Action::Automatic
            );
            assert_eq!(updater.current(job.id()), action != Action::Automatic);
            assert!(updater.result.borrow().is_some());
            // Changing the proxy always revokes the task, including A → B → A.
            assert!(updater.reset_settings(true, false));
            assert!(updater.reset_settings(true, false));
            assert!(updater.finish(job.id()).is_none());
            assert!(updater.result.borrow().is_none());
            assert!(job.await.unwrap_err().is_cancelled());
        }
    }
}
