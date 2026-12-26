//! A poll may have one user request waiting behind it. Reads can be
//! abandoned when the panel closes, but a confirmed write needs its result.
use super::{Action, Activity, App, Request, Response, flyout, refresh_change};
use slint::TimerMode;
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

impl Flight {
    fn classify(request: &Request) -> (Self, Activity) {
        if matches!(request.action, Action::Status) {
            (Self::Poll, Activity::Idle)
        } else if request.confirmed {
            (Self::Writing, Activity::Apply)
        } else if matches!(request.action, Action::GpuProcesses)
            && super::service::uses_system_bus()
        {
            (Self::Authorizing, Activity::Authorize)
        } else if request.dry_run {
            (Self::Reading, Activity::Preview)
        } else if matches!(request.action, Action::Probe) {
            (Self::Reading, Activity::Refresh)
        } else {
            (Self::Reading, Activity::Read)
        }
    }
}

impl App {
    pub(super) fn writing(&self) -> bool {
        self.flight.get() == Flight::Writing
            || self.queued.borrow().as_ref().is_some_and(|r| r.confirmed)
    }

    pub(super) fn schedule(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        self.settle_focus(&ui);
        #[cfg(windows)]
        self.refresh_tray_theme();
        // A screen can shrink without a move, resize or DPI event for this window.
        if ui.get_pinned() && self.panel_visible() && self.anchor.refresh(&ui) {
            self.anchor.place(&ui, false);
        }
        let config = self.config.borrow();
        let m = &config.monitor;
        let low_battery = self.snapshot.borrow().as_ref().is_some_and(|s| {
            s.ac_connected == Some(false)
                && s.batteries
                    .iter()
                    .any(|b| b.percent.is_some_and(|v| v < 20.))
        });
        let requested = if !self.panel_visible() {
            m.tray_interval_ms
        } else if ui.get_page() == "monitoring" {
            m.realtime_interval_ms
        } else {
            m.overview_interval_ms
        };
        // Battery saving may slow an existing schedule, never speed it up.
        let milliseconds = requested.clamp(if low_battery { 30_000 } else { 500 }, 60_000);
        ui.set_sample_interval_ms(milliseconds as i32);
        self.history.borrow_mut().expect_poll(milliseconds);
        let weak = Rc::downgrade(self);
        self.timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(milliseconds),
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
        let (flight, activity) = Flight::classify(&request);
        let poll = flight == Flight::Poll;
        if !poll {
            self.feedback.stop();
            ui.set_message("".into());
        }
        if self.flight.get() != Flight::Idle {
            // A user may confirm a preview while a background read is in progress.
            // Keep exactly one user request and serialize it behind the read.
            if !poll && self.flight.get() == Flight::Poll && self.queued.borrow().is_none() {
                ui.set_activity(activity);
                self.queued.replace(Some(request));
            }
            return;
        }
        self.timer.stop();
        if !poll {
            ui.set_activity(activity);
            ui.set_error("".into());
            if matches!(request.action, Action::Probe) {
                ui.set_service_error("".into());
                ui.set_can_start_service(super::service::uses_system_bus());
            }
        }
        #[cfg(not(windows))]
        use crate::client::call;
        #[cfg(windows)]
        use crate::client::tray_call as call;
        self.flight.set(flight);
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
            if flight == Flight::Reading && epoch != app.panel_epoch.get() {
                return;
            }
            let job = app.runtime.spawn(call(outgoing, timeout));
            if flight == Flight::Reading {
                app.read_abort.set(Some(job.abort_handle()));
            }
            let response = job
                .await
                .unwrap_or_else(|_| Response::new(5, "IPC task stopped"));
            app.complete(epoch, request, response);
        }) {
            self.quick_levels.clear(&ui);
            self.flight.set(Flight::Idle);
            ui.set_activity(Activity::Idle);
            ui.set_error(e.to_string().into());
            self.schedule();
        }
    }

    pub(super) fn complete(self: &Rc<Self>, epoch: u64, request: Request, response: Response) {
        // An aborted read still wakes its waiter. Never release a newer
        // operation's lock, consume its queue or replace its abort handle.
        if Flight::classify(&request).0 == Flight::Reading {
            if epoch != self.panel_epoch.get() {
                return;
            }
            self.read_abort.take();
        }
        let finished = self.flight.replace(Flight::Idle);
        self.receive_for_epoch(epoch, request, response);
        if let Some(next) = self.queued.take() {
            self.send(next);
        } else if finished == Flight::StartQueued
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
        if self.panel_epoch.get() == epoch || !flyout::cancel_on_hide(&request) {
            self.record_outcome(&request, &response);
            self.receive(request, response);
        } else if let Some(ui) = self.ui.upgrade()
            && ui.get_activity() == Activity::Authorize
            && matches!(request.action, Action::GpuProcesses)
        {
            ui.set_activity(Activity::Idle);
        }
    }
}
