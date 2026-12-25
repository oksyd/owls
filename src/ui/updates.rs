//! User-initiated updates stay in the unprivileged tray process.
use std::{cell::RefCell, rc::Rc, time::Duration};

use slint::{ComponentHandle, Timer, TimerMode};

use super::{App, Flyout, Settings};

mod install;
mod release;

use release::Check;
pub(super) use release::validate_proxy;

#[derive(Default)]
pub(super) struct Updater {
    daily: Timer,
    offered: RefCell<Option<release::Binary>>,
}

fn running(ui: &Flyout) -> bool {
    matches!(
        ui.get_update_state().as_str(),
        "checking" | "downloading" | "installing"
    )
}

fn failed(ui: &Flyout, code: &str) {
    ui.set_update_error(code.into());
    ui.set_update_state("error".into());
}

pub(super) fn bind(app: &Rc<App>, ui: &Flyout) {
    // Graviola requires CPU instructions that some older PCs and VMs lack.
    // Keep the release page accessible without starting the network client.
    let supported = graviola::util::is_cpu_supported();
    let a = app.clone();
    ui.on_update_action(move |action| {
        let Some(ui) = a.ui.upgrade() else { return };
        if running(&ui) || a.dialog.get() {
            return;
        }
        match action.as_str() {
            "check" if supported => a.check_updates(),
            "install" if ui.get_update_state() == "available" => a.install_update(&ui),
            "release" => {
                let panel = ui.as_weak();
                // Some xdg-open implementations wait until the browser exits.
                std::thread::spawn(move || {
                    if install::open_release().is_err() {
                        let _ =
                            panel.upgrade_in_event_loop(|ui| ui.set_update_error("browser".into()));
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
        if ui.get_update_state() == "manual" {
            return;
        }
        let config = self.config.borrow();
        if key == "http_proxy" || config.network.http_proxy != previous.network.http_proxy {
            self.updater.offered.take();
            ui.set_update_error("".into());
            ui.set_update_state("idle".into());
        }
        if config.privacy.check_updates != previous.privacy.check_updates {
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
                    app.check_updates();
                }
            });
        self.check_updates();
    }

    fn check_updates(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        if running(&ui) {
            return;
        }
        self.updater.offered.take();
        ui.set_update_error("".into());
        ui.set_update_sha("".into());
        ui.set_update_state("checking".into());
        let proxy = self.config.borrow().network.http_proxy.clone();
        let job = self.runtime.spawn(release::check(proxy.clone()));
        let app = self.clone();
        if slint::spawn_local(async move {
            let outcome = job.await.unwrap_or(Err("network"));
            let Some(ui) = app.ui.upgrade() else { return };
            if app.config.borrow().network.http_proxy != proxy {
                return;
            }
            match outcome {
                Ok(Check::Current) => ui.set_update_state("current".into()),
                Ok(Check::Unavailable) => ui.set_update_state("unavailable".into()),
                Ok(Check::New {
                    version,
                    notes,
                    binary,
                }) => {
                    ui.set_update_version(version.into());
                    ui.set_update_notes(notes.into());
                    if let Some(binary) = binary {
                        ui.set_update_sha(binary.sha.as_str().into());
                        app.updater.offered.replace(Some(binary));
                        ui.set_update_state("available".into());
                    } else {
                        ui.set_update_state("managed".into());
                    }
                }
                Err(code) => failed(&ui, code),
            }
        })
        .is_err()
        {
            failed(&ui, "network");
        }
    }

    fn install_update(self: &Rc<Self>, ui: &Flyout) {
        if ui.get_busy() {
            ui.set_update_error("busy".into());
            return;
        }
        let Some(binary) = self.updater.offered.take() else {
            return;
        };
        ui.set_update_error("".into());
        ui.set_update_progress(0);
        ui.set_update_state("downloading".into());

        let proxy = self.config.borrow().network.http_proxy.clone();
        let panel = ui.as_weak();
        let job = self
            .runtime
            .spawn(release::download(proxy.clone(), binary, move |percent| {
                let _ = panel.upgrade_in_event_loop(move |ui| ui.set_update_progress(percent));
            }));
        let app = self.clone();
        if slint::spawn_local(async move {
            let result = job.await.unwrap_or(Err("network"));
            let Some(ui) = app.ui.upgrade() else { return };
            let file = match result {
                Ok(file) => file,
                Err(code) => return failed(&ui, code),
            };
            ui.set_update_state("installing".into());
            let prepared = app
                .runtime
                .spawn_blocking(move || install::prepare(file))
                .await;
            // Commit only on the live event loop. Exiting during download or
            // staging drops the temporary files without restarting the tray.
            if app.dialog.get()
                || ui.get_busy()
                || app.queued.borrow().is_some()
                || app.config.borrow().network.http_proxy != proxy
            {
                return failed(&ui, "busy");
            }
            let Ok(Ok(update)) = prepared else {
                return failed(&ui, "install");
            };
            if update.apply().is_err() {
                return failed(&ui, "install");
            }
            let _ = slint::quit_event_loop();
        })
        .is_err()
        {
            failed(ui, "install");
        }
    }
}
