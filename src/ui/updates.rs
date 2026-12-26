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
    TestProxy,
    Download,
}

// Clearing the field explicitly opts into a direct connection. Never treat
// malformed input (including a pasted blank) as permission to bypass a proxy.
fn draft_proxy(input: &str) -> Option<&str> {
    let trimmed = input.trim();
    if trimmed.is_empty() && !input.is_empty() {
        return None;
    }
    validate_proxy(trimmed).ok().map(|()| trimmed)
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

    pub(super) fn manual_in_progress(&self) -> bool {
        self.replacing.get()
            || matches!(
                *self.active.borrow(),
                Some((Action::Check | Action::TestProxy | Action::Download, _))
            )
    }

    fn current(&self, id: Id) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|(_, task)| task.id() == id)
    }

    fn cancel(&self) -> Option<Action> {
        let (action, task) = self.active.take()?;
        task.abort();
        Some(action)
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
        stop_daily && automatic && self.cancel().is_some()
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
        let (state, version, notes, binary) = match result.as_ref() {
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
                binary.as_ref(),
            ),
            Some(Check::Current) => ("current", "", "", None),
            Some(Check::Unavailable) => ("unavailable", "", "", None),
            None if !error.is_empty() => ("error", "", "", None),
            None => ("idle", "", "", None),
        };
        ui.set_update_version(version.into());
        ui.set_update_notes(notes.into());
        ui.set_update_sha(binary.map_or("", |file| file.sha.as_str()).into());
        ui.set_update_size(
            binary
                .map(|file| file.download_size().into())
                .unwrap_or_default(),
        );
        ui.set_update_progress(0);
        ui.set_update_error(error.into());
        ui.set_update_state(state.into());
    }

    // A test uses the same GitHub checks as a normal refresh. Its result
    // belongs to this edit only, never to the saved connection or installer.
    fn report_check(&self, ui: &Flyout, action: Action, result: Result<Check, &'static str>) {
        if action == Action::TestProxy {
            ui.set_proxy_test(result.err().unwrap_or("ok").into());
            return;
        }
        match result {
            Ok(check) => {
                self.result.replace(Some(check));
                self.display(ui, "");
            }
            Err(code) => self.display(ui, self.failure(action, code)),
        }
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
    ui.on_valid_proxy(|text| draft_proxy(&text).is_some());
    // Graviola requires CPU instructions that some older PCs and VMs lack.
    // Keep the release page accessible without starting the network client.
    let supported = graviola::util::is_cpu_supported();
    let a = app.clone();
    ui.on_update_action(move |action| {
        let Some(ui) = a.ui.upgrade() else { return };
        if action == "cancel" {
            match a.updater.cancel() {
                Some(Action::TestProxy) => ui.set_proxy_test("".into()),
                Some(_) => a.updater.display(&ui, ""),
                None => {}
            }
            return;
        }
        if a.updater.running() || a.dialog() {
            return;
        }
        match action.as_str() {
            "check" if supported => a.start_update(Action::Check),
            "test-proxy" if supported => a.start_update(Action::TestProxy),
            "install" if supported && !ui.get_settings_failed() => {
                a.request_restart(&ui, super::Decision::Update);
            }
            "release" => {
                let panel = ui.as_weak();
                // Some xdg-open implementations wait until the browser exits.
                std::thread::spawn(move || {
                    if install::open_release().is_err() {
                        let _ = panel.upgrade_in_event_loop(|ui| {
                            if ui.get_settings_failed()
                                || matches!(
                                    ui.get_update_state().as_str(),
                                    "available" | "managed" | "manual" | "error"
                                )
                            {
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
    pub(super) fn settings_unavailable(&self, ui: &Flyout) {
        ui.set_settings_failed(true);
        // An explicit draft test does not use the broken preferences.
        let saved_route = matches!(
            *self.updater.active.borrow(),
            Some((Action::Automatic | Action::Check | Action::Download, _))
        );
        if saved_route {
            self.updater.cancel();
            self.updater.display(ui, "");
        }
    }

    pub(super) fn update_settings(self: &Rc<Self>, ui: &Flyout, previous: Settings, key: &str) {
        if key == "recover" || ui.get_update_write_error() == key {
            ui.set_update_write_error("".into());
        }
        ui.set_settings_failed(false);
        if !graviola::util::is_cpu_supported() || self.updater.replacing.get() {
            return;
        }
        let config = self.config.borrow();
        let daily_changed = config.privacy.check_updates != previous.privacy.check_updates;
        if self.updater.reset_settings(
            config.network.http_proxy != previous.network.http_proxy,
            daily_changed && !config.privacy.check_updates,
        ) {
            ui.set_proxy_test("".into());
            self.updater.display(ui, "");
        } else if key == "http_proxy" && ui.get_update_error() == "proxy" {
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
                let Some(app) = weak.upgrade() else { return };
                // An external edit may have revoked daily checks or changed
                // the proxy since startup. Never use yesterday's route then.
                let Ok(stored) = super::settings::load() else {
                    if let Some(ui) = app.ui.upgrade() {
                        app.settings_unavailable(&ui);
                    }
                    return;
                };
                if stored.privacy.check_updates
                    && stored.network.http_proxy == app.config.borrow().network.http_proxy
                {
                    app.start_update(Action::Automatic);
                }
            });
        self.start_update(Action::Automatic);
    }

    fn can_restart(&self, ui: &Flyout) -> bool {
        !ui.get_busy()
            && !ui.get_settings_failed()
            && !ui.get_exporting()
            && !self.dialog()
            && !self.writing()
            && self.queued.borrow().is_none()
            && !ui.get_unsaved_proxy()
    }

    pub(super) fn install_update(self: &Rc<Self>, ui: &Flyout) {
        if ui.get_update_state() == "available" {
            self.start_update(Action::Download);
        }
    }

    fn update_proxy(&self, ui: &Flyout, action: Action) -> Option<String> {
        if action == Action::TestProxy {
            return draft_proxy(&ui.get_proxy_draft()).map(str::to_owned);
        }
        // An empty fallback after a failed load is not permission to connect
        // directly. Check the saved value before starting any background job.
        if ui.get_settings_failed() {
            return None;
        }
        let config = self.config.borrow();
        let proxy = &config.network.http_proxy;
        validate_proxy(proxy).ok()?;
        Some(proxy.clone())
    }

    fn start_update(self: &Rc<Self>, action: Action) {
        let Some(ui) = self.ui.upgrade() else { return };
        // Only an explicit test may use an unsaved connection. All other
        // actions wait for Save or Revert before using the saved settings.
        if self.updater.running() || ui.get_unsaved_proxy() != (action == Action::TestProxy) {
            return;
        }
        let Some(proxy) = self.update_proxy(&ui, action) else {
            return;
        };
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

        if action == Action::TestProxy {
            ui.set_proxy_test("checking".into());
        } else {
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
        }
        // Consent covers only the notes visible when installation started.
        let notes = ui.get_share_options();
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
                Ok(Outcome::Prepared(update)) => {
                    let current = ui.get_share_options();
                    if app.share.has_draft(&ui)
                        && (current.vendor != notes.vendor || current.die != notes.die)
                    {
                        app.updater.display(&ui, "busy");
                    } else {
                        app.commit_update(&ui, update).await;
                    }
                }
                Ok(Outcome::Checked(check)) => app.updater.report_check(&ui, action, Ok(check)),
                Err(code) => app.updater.report_check(&ui, action, Err(code)),
            }
        })
        .is_err()
        {
            self.updater.cancel();
            self.updater.report_check(&ui, action, Err("network"));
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
        ui.set_activity(super::Activity::Install);
        ui.set_update_state("installing".into());
        if matches!(
            self.runtime.spawn_blocking(move || update.apply()).await,
            Ok(Ok(()))
        ) {
            guard.commit();
            let _ = slint::quit_event_loop();
        } else {
            self.updater.replacing.set(false);
            ui.set_activity(super::Activity::Idle);
            self.schedule();
            self.updater.display(ui, "install");
        }
    }
}

#[cfg(test)]
pub(super) fn check_update_navigation(ui: &Flyout, app: &Rc<App>) {
    let updater = &app.updater;
    let initial = ui.get_update_state();
    let start = |action| {
        ui.invoke_navigate("settings".into());
        ui.invoke_navigate("updates".into());
        let job = app.runtime.spawn(std::future::pending::<()>());
        updater.active.replace(Some((action, job.abort_handle())));
        job
    };
    let reopen = || {
        app.hide_panel();
        app.show_panel(true).unwrap();
    };

    // A manual check that fails while hidden should reopen on the retry action.
    let check = start(Action::Check);
    app.hide_panel();
    assert!(updater.finish(check.id()) == Some(Action::Check));
    check.abort();
    updater.display(ui, "network");
    app.show_panel(true).unwrap();
    assert_eq!(ui.get_page(), "updates");
    assert_eq!(ui.get_update_error(), "network");
    ui.invoke_back();
    assert_eq!(ui.get_page(), "settings");
    ui.invoke_back();

    let _download = start(Action::Download);
    ui.set_update_state("downloading".into());
    ui.set_update_progress(42);
    reopen();
    assert_eq!(ui.get_page(), "updates");
    assert_eq!(ui.get_update_progress(), 42);
    ui.invoke_update_action("cancel".into());
    assert!(!updater.running());
    reopen();
    assert_eq!(ui.get_page(), "overview");

    // An explicit navigation away and a daily check both keep normal dismissal.
    let _manual = start(Action::Check);
    ui.invoke_back();
    reopen();
    assert_eq!(ui.get_page(), "overview");
    assert!(updater.cancel() == Some(Action::Check));
    let _daily = start(Action::Automatic);
    reopen();
    assert_eq!(ui.get_page(), "overview");
    assert!(updater.cancel() == Some(Action::Automatic));

    // Testing a draft cannot replace the saved route's release or clear
    // its last failure, even if GitHub returns a different result.
    let test = start(Action::TestProxy);
    let saved = ui.get_http_proxy();
    ui.set_proxy_draft("http://proxy.example.com:8080".into());
    updater.result.replace(Some(Check::New {
        version: "2.0.0".into(),
        notes: String::new(),
        binary: None,
    }));
    updater.display(ui, "network");
    ui.set_proxy_test("checking".into());
    reopen();
    assert_eq!(ui.get_page(), "updates");
    ui.invoke_update_action("cancel".into());
    assert!(updater.finish(test.id()).is_none());
    assert!(ui.get_proxy_test().is_empty());
    updater.report_check(ui, Action::TestProxy, Err("rate_limit"));
    assert_eq!(ui.get_proxy_test(), "rate_limit");
    updater.report_check(ui, Action::TestProxy, Ok(Check::Current));
    assert_eq!(ui.get_proxy_test(), "ok");
    assert_eq!(ui.get_update_error(), "network");
    assert_eq!(ui.get_update_version(), "2.0.0");
    assert!(matches!(*updater.result.borrow(), Some(Check::New { .. })));
    assert_eq!(ui.get_http_proxy(), saved);

    // A broken file must stop requests on the saved connection without
    // discarding a draft, its explicit test, or the pinned release.
    let draft = ui.get_proxy_draft();
    let probe = app.runtime.spawn(std::future::pending::<()>());
    updater
        .active
        .replace(Some((Action::TestProxy, probe.abort_handle())));
    app.settings_unavailable(ui);
    assert!(updater.current(probe.id()));
    assert_eq!(
        app.update_proxy(ui, Action::TestProxy).as_deref(),
        Some(draft.as_str())
    );
    assert!(updater.cancel() == Some(Action::TestProxy));
    for action in [Action::Automatic, Action::Check, Action::Download] {
        let request = app.runtime.spawn(std::future::pending::<()>());
        updater
            .active
            .replace(Some((action, request.abort_handle())));
        app.settings_unavailable(ui);
        assert!(updater.finish(request.id()).is_none());
        assert!(app.update_proxy(ui, action).is_none());
    }
    ui.set_update_write_error("http_proxy".into());
    updater.display(ui, "network");
    assert_eq!(ui.get_update_write_error(), "http_proxy");
    app.update_settings(ui, Settings::default(), "recover");
    app.preferences().unwrap();
    assert!(!ui.get_settings_failed());
    assert!(ui.get_update_write_error().is_empty());
    assert_eq!(ui.get_update_error(), "network");
    assert_eq!(ui.get_update_version(), "2.0.0");
    assert_eq!(ui.get_proxy_draft(), draft);
    assert_eq!(ui.get_http_proxy(), saved);
    ui.set_update_write_error("check_updates".into());
    app.update_settings(ui, Settings::default(), "http_proxy");
    assert_eq!(ui.get_update_write_error(), "check_updates");
    app.update_settings(ui, Settings::default(), "check_updates");
    assert!(ui.get_update_write_error().is_empty());
    ui.set_proxy_draft(saved);
    ui.set_proxy_test("".into());
    updater.result.take();
    updater.display(ui, "");
    reopen();
    ui.set_update_state(initial);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::pending;

    #[test]
    fn proxy_test_never_falls_back_to_direct() {
        assert_eq!(draft_proxy(""), Some(""));
        let proxy = "http://proxy.example.com:8080";
        assert_eq!(draft_proxy(&format!(" {proxy} ")), Some(proxy));
        for invalid in ["  ", "http://", "host:8080", "http://user@host:80"] {
            assert_eq!(draft_proxy(invalid), None);
        }
    }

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
        assert!(updater.cancel() == Some(Action::Download));
        let retry = tokio::spawn(pending::<()>());
        updater
            .active
            .replace(Some((Action::Download, retry.abort_handle())));
        assert!(!updater.current(old));
        assert!(updater.finish(old).is_none());
        assert!(updater.current(retry.id()));
        assert!(updater.cancel() == Some(Action::Download));
        assert!(retry.await.unwrap_err().is_cancelled());
        assert!(!updater.running());
    }

    #[tokio::test]
    async fn turning_off_daily_checks_cancels_only_the_automatic_request() {
        for action in [
            Action::Automatic,
            Action::Check,
            Action::TestProxy,
            Action::Download,
        ] {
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
