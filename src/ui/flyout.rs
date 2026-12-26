//! Closing the popup invalidates its preview, including replies still in flight.
use super::{
    Action, App, Flight, Flyout, Request, Response, Snapshot, Tray, Words, editor::Draft,
    session_change, view,
};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
use slint::{ComponentHandle, Image, Model, PlatformError};
use std::rc::Rc;

pub(super) fn cancel_on_hide(request: &Request) -> bool {
    request.dry_run
        || matches!(
            request.action,
            Action::GpuProcesses | Action::ProfileShow { .. } | Action::CurveShow { .. }
        )
}

pub(super) fn process_list(ui: &Flyout, response: &Response) -> String {
    let label = |key: &str| ui.global::<Words>().invoke_title(key.into()).to_string();
    if !response.success {
        return label(&response.message);
    }
    let Some(rows) = response.data.as_array() else {
        return label("unavailable");
    };
    if rows.is_empty() {
        return label("gpu_free");
    }
    let mut lines = vec![label("gpu_processes")];
    for row in rows {
        lines.push(format!(
            "{}  ·  PID {}  ·  {}",
            view::raw(&row["name"]),
            view::raw(&row["pid"]),
            view::raw(&row["device"])
        ));
    }
    lines.join("\n")
}

impl App {
    pub(super) fn panel_visible(&self) -> bool {
        self.ui.upgrade().is_some_and(|ui| ui.window().is_visible())
    }

    fn lost_focus(self: &Rc<Self>) {
        // Without a tray there is no way to recall a hidden panel.
        if !matches!(self.flight.get(), Flight::Authorizing | Flight::Writing)
            && self.tray.is_some()
            && self.ui.upgrade().is_some_and(|ui| !ui.get_pinned())
        {
            self.hide_panel();
        }
    }

    pub(super) fn dismiss_panel(self: &Rc<Self>, close: bool) {
        if self.tray.is_none() || close && !self.config.borrow().ui.close_to_tray {
            self.request_exit();
        } else if !self.updater.replacing.get() {
            self.hide_panel();
        }
    }

    // Closing and cancelling a pending recheck both retire the current
    // preview. A late result cannot restore it or approve another value.
    fn cancel_reads(&self, panel: &Flyout) {
        self.quick_levels.cancel_pending(panel);
        self.panel_epoch.set(self.panel_epoch.get().wrapping_add(1));
        if self.queued.borrow().as_ref().is_some_and(cancel_on_hide) {
            self.queued.take();
            panel.set_busy(false);
        }
        self.invalidate_review();
    }

    pub(super) fn hide_panel(self: &Rc<Self>) {
        let Some(panel) = self.ui.upgrade().filter(|p| p.window().is_visible()) else {
            return;
        };
        self.cancel_reads(&panel);
        panel.set_showing_result(false);
        panel.set_exit_warning(Default::default());
        self.feedback.stop();
        panel.set_message("".into());
        let _ = panel.hide();
        // Keep drafts in memory only. A fresh preview is required on return.
        if !self.unsaved(&panel) {
            self.trail.borrow_mut().clear();
            panel.set_page("overview".into());
            self.share.clear(&panel);
        }
        panel.set_pinned(false);
        panel.set_expanded(false);
        self.schedule();
    }

    pub(super) fn show_panel(self: &Rc<Self>, from_tray: bool) -> Result<(), PlatformError> {
        let Some(ui) = self.ui.upgrade() else {
            return Ok(());
        };
        if self.panel_visible() {
            return Ok(());
        }
        self.anchor.reset(from_tray && ui.get_tray());
        self.paint();
        self.anchor.prepare(&ui);
        ui.show()?;
        if let Some(message) = self.unread_success.take() {
            self.notify_success(&ui, &message);
        }
        if self.flight.get() == Flight::Idle {
            self.send(Request::new(Action::Status));
        }
        Ok(())
    }

    pub(super) fn dialog(&self) -> bool {
        self.ui.upgrade().is_some_and(|ui| ui.get_modal())
    }

    pub(super) fn profile_editor(
        &self,
        ui: &Flyout,
        state: &Snapshot,
        profile: Option<crate::core::profile::Profile>,
    ) {
        match super::profiles::Draft::open(ui, state, profile) {
            Ok(draft) => {
                ui.set_profile_copied(false);
                self.editing.replace(Some(Draft::Profile(draft)));
            }
            Err(error) => ui.set_error(error.into()),
        }
    }

    pub(super) fn submit(self: &Rc<Self>, token: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.dialog() || ui.get_busy() {
            return;
        }
        let snapshot = self.snapshot.borrow();
        let Some(state) = snapshot.as_ref() else {
            return;
        };
        if token == super::profiles::CAPTURE && state.service != "local" {
            self.profile_editor(&ui, state, None);
            return;
        }
        let Ok(action) = serde_json::from_str::<Action>(token) else {
            return;
        };
        if state.service == "local" && !session_change(state, &action) {
            return;
        }
        if matches!(
            &action,
            Action::ProfileImport { .. } | Action::RuleSave { .. }
        ) || matches!(&action, Action::Set { change } if change.value.is_null())
        {
            match Draft::open(&ui, state, action) {
                Ok(draft) => {
                    self.editing.replace(Some(draft));
                }
                Err(error) => ui.set_error(error.into()),
            }
        } else {
            let mut request = Request::new(action);
            request.dry_run = !matches!(
                request.action,
                Action::ProfileShow { .. } | Action::CurveShow { .. }
            );
            self.send(request);
        }
    }

    pub(super) fn finish_edit(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        if ui.get_busy() || ui.get_quitting() || !ui.get_online() || !ui.get_preview().is_empty() {
            return;
        }
        let (draft, snapshot) = (self.editing.borrow(), self.snapshot.borrow());
        let (Some(draft), Some(s)) = (draft.as_ref(), snapshot.as_ref()) else {
            return;
        };
        if !draft.connected(s) {
            return;
        }
        match draft.action(&ui.get_edit_fields(), s) {
            Ok(action) if s.service != "local" || session_change(s, &action) => {
                ui.set_validation_error("".into());
                let mut request = Request::new(action);
                request.dry_run = true;
                self.send(request);
            }
            Ok(_) => ui.set_validation_error("Hardware access denied".into()),
            Err(message) => ui.set_validation_error(message.into()),
        }
    }

    pub(super) fn answer(self: &Rc<Self>, yes: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        if ui.get_busy() {
            if !yes && !self.writing() && ui.get_levels().labels.row_count() > 0 {
                self.cancel_reads(&ui);
            }
            return;
        }
        if ui.get_showing_result() {
            ui.set_showing_result(false);
            return;
        }
        if ui.get_quitting() {
            let approval = ui.get_exit_warning();
            ui.set_exit_warning(Default::default());
            if yes {
                self.exit_with(Some(approval));
            }
            return;
        }
        if ui.get_preview().is_empty() {
            if !yes {
                self.dismiss();
                self.paint();
            }
            return;
        }
        if yes && !ui.get_confirmable() {
            return;
        }
        let request = self.pending.take();
        self.invalidate_review();
        if let Some(request) = request
            && yes
            && ui.get_online()
        {
            self.send(request);
        }
    }

    pub(super) fn invalidate_review(&self) {
        self.pending.take();
        self.recheck.stop();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_preview("".into());
            ui.set_levels(Default::default());
            ui.set_graphics_review(Default::default());
            ui.set_confirmable(false);
            ui.set_curve("".into());
            ui.set_points(Default::default());
        }
    }

    pub(super) fn dismiss(&self) {
        self.invalidate_review();
        self.editing.take();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_editor("".into());
            ui.set_edit_fields(Default::default());
            ui.set_edit_options(Default::default());
            ui.set_profile_fields(Default::default());
            ui.set_editor_prompt("".into());
            ui.set_validation_error("".into());
        }
    }

    pub(super) fn record_outcome(&self, request: &Request, response: &Response) {
        if self.editing.borrow().is_none()
            || matches!(request.action, Action::Status | Action::Probe)
        {
            return;
        }
        if request.confirmed && (response.success || response.outcome().is_pending()) {
            self.dismiss();
        } else if !response.success
            && let Some(ui) = self.ui.upgrade()
        {
            ui.set_validation_error(response.message.as_str().into());
        }
    }
}

pub(super) fn tray_image() -> Result<Image, PlatformError> {
    // A native tray host consumes pixel data, not the desktop theme's SVG brush.
    #[cfg(windows)]
    let light = super::windows::light_taskbar();
    #[cfg(target_os = "linux")]
    let light = false;
    let svg = include_str!("assets/branding/owls-symbolic.svg")
        .replace("currentColor", if light { "#192536" } else { "#F2F3F4" });
    Image::load_from_svg_data(svg.as_bytes())
        .map_err(|_| PlatformError::Other("Cannot load Owls tray icon".into()))
}

pub(super) fn bind(app: &Rc<App>, tray: &Tray) {
    if let Some(ui) = app.ui.upgrade() {
        let menu = tray.as_weak();
        ui.on_shortcuts_locked(move |locked| {
            if let Some(tray) = menu.upgrade() {
                tray.set_shortcuts_locked(locked);
            }
        });
    }
    let a = app.clone();
    tray.on_quick(move || {
        if a.panel_visible() {
            a.hide_panel();
        } else if let Err(err) = a.show_panel(true) {
            eprintln!("Owls: {err}");
        }
    });
}

pub(super) fn bind_panel(app: &Rc<App>, panel: &Flyout) {
    let a = app.clone();
    let mut focused = false;
    let mut placed = None;
    panel.window().on_winit_window_event(move |window, event| {
        let epoch = a.panel_epoch.get();
        let first = placed != Some(epoch);
        match event {
            WindowEvent::RedrawRequested | WindowEvent::Resized(_)
                if window.is_visible() && (first || matches!(event, WindowEvent::Resized(_))) =>
            {
                if let Some(panel) = a.ui.upgrade()
                    && a.anchor.place(&panel, first)
                {
                    placed = Some(epoch);
                }
            }
            WindowEvent::Focused(true) => focused = true,
            WindowEvent::Focused(false) if focused => {
                focused = false;
                a.lost_focus();
            }
            _ => {}
        }
        EventResult::Propagate
    });
    let a = app.clone();
    panel.on_processes(move || {
        if !a.dialog()
            && a.ui
                .upgrade()
                .is_some_and(|p| p.get_can_inspect() && !p.get_busy())
        {
            a.send(Request::new(Action::GpuProcesses));
        }
    });
    let a = app.clone();
    panel.on_dismiss(move || a.dismiss_panel(true));
    let a = app.clone();
    panel.window().on_close_requested(move || {
        a.dismiss_panel(true);
        // dismiss_panel decides whether to hide, quit or wait for readback.
        slint::CloseRequestResponse::KeepWindowShown
    });
}
