//! A poll may have one user request waiting behind it. Reads can be
//! abandoned when the panel closes, but a confirmed write needs its result.
use super::{Action, App, Request, Response, flyout, refresh_change};
use slint::{ComponentHandle, TimerMode};
use std::{rc::Rc, time::Duration};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Flight {
    #[default]
    Idle,
    Poll,
    StartQueued,
    Reading,
    Authorizing,
    Writing,
}

impl App {
    pub(super) fn writing(&self) -> bool {
        self.flight.get() == Flight::Writing
            || self.queued.borrow().as_ref().is_some_and(|r| r.confirmed)
    }

    pub(super) fn schedule(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let config = self.config.borrow();
        let m = &config.monitor;
        let low_battery = self.snapshot.borrow().as_ref().is_some_and(|s| {
            s.ac_connected == Some(false)
                && s.batteries
                    .iter()
                    .any(|b| b.percent.is_some_and(|v| v < 20.))
        });
        let milliseconds = if low_battery {
            30_000
        } else if !ui.window().is_visible() || ui.window().is_minimized() {
            m.tray_interval_ms
        } else if ui.get_page() == "monitoring" {
            m.realtime_interval_ms
        } else {
            m.overview_interval_ms
        };
        let weak = Rc::downgrade(self);
        self.timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(milliseconds.clamp(500, 60_000)),
            move || {
                if let Some(app) = weak.upgrade() {
                    app.send(Request::new(Action::Status));
                }
            },
        );
    }

    pub(super) fn send(self: &Rc<Self>, request: Request) {
        if self.updater.replacing.get() {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let poll = matches!(request.action, Action::Status);
        if !poll {
            self.feedback.stop();
            ui.set_message("".into());
        }
        if self.flight.get() != Flight::Idle {
            // A user may confirm a preview while a background read is in progress.
            // Keep exactly one user request and serialize it behind the read.
            if !poll && self.flight.get() == Flight::Poll && self.queued.borrow().is_none() {
                ui.set_busy(true);
                self.queued.replace(Some(request));
            }
            return;
        }
        self.timer.stop();
        if !poll {
            ui.set_busy(true);
            ui.set_error("".into());
            if matches!(request.action, Action::Probe) {
                ui.set_can_start_service(super::service::uses_system_bus());
            }
        }
        #[cfg(not(windows))]
        use crate::client::call;
        #[cfg(windows)]
        use crate::client::tray_call as call;
        self.flight.set(if poll {
            Flight::Poll
        } else if request.confirmed {
            Flight::Writing
        } else if cfg!(target_os = "linux")
            && !crate::ipc::session()
            && matches!(request.action, Action::GpuProcesses)
        {
            Flight::Authorizing
        } else {
            Flight::Reading
        });
        let outgoing = request.clone();
        #[cfg(target_os = "linux")]
        let outgoing = Request {
            interactive: true,
            ..outgoing
        };
        let timeout = Duration::from_secs(if refresh_change(&request.action) {
            47
        } else {
            12
        });
        let app = self.clone();
        let epoch = self.panel_epoch.get();
        // Only the Tokio task touches IPC. All component handles stay on the event loop.
        if let Err(e) = slint::spawn_local(async move {
            // Do not start a write unless its completion can be delivered.
            let response = app
                .runtime
                .spawn(call(outgoing, timeout))
                .await
                .unwrap_or_else(|_| Response::new(5, "IPC task stopped"));
            app.complete(epoch, request, response);
        }) {
            self.quick_levels.clear(&ui);
            self.flight.set(Flight::Idle);
            ui.set_busy(false);
            ui.set_error(e.to_string().into());
            self.schedule();
        }
    }

    pub(super) fn complete(self: &Rc<Self>, epoch: u64, request: Request, response: Response) {
        let start = self.flight.replace(Flight::Idle) == Flight::StartQueued;
        self.receive_for_epoch(epoch, request, response);
        if let Some(next) = self.queued.take() {
            self.send(next);
        } else if start
            && epoch == self.panel_epoch.get()
            && let Some(ui) = self.ui.upgrade()
        {
            ui.invoke_start_service();
        }
        if self.flight.get() == Flight::Idle {
            self.schedule();
        }
    }

    pub(super) fn receive_for_epoch(&self, epoch: u64, request: Request, response: Response) {
        // A hidden panel no longer has a reviewer for an incoming preview.
        // Already confirmed writes still need their final readback.
        if self.panel_epoch.get() != epoch && flyout::cancel_on_hide(&request) {
            if let Some(ui) = self.ui.upgrade() {
                ui.set_busy(false);
            }
        } else {
            self.record_outcome(&request, &response);
            self.receive(request, response);
        }
    }
}
