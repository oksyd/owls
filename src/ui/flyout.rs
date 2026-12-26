//! Closing the popup invalidates its preview, including replies still in flight.
use super::{
    Action, Activity, App, Decision, Flight, Flyout, Request, Response, ResultView, Snapshot, Tray,
    Words,
    editor::{Draft, Editing},
    session_change, view,
};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
use slint::{ComponentHandle, Image, PlatformError};
use std::rc::Rc;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PanelState {
    #[default]
    Normal,
    Minimized,
    DismissWhenIdle,
}

pub(super) fn cancel_on_hide(request: &Request) -> bool {
    request.dry_run
        || matches!(
            request.action,
            Action::GpuProcesses | Action::ProfileShow { .. } | Action::CurveShow { .. }
        )
}

impl App {
    pub(super) fn panel_visible(&self) -> bool {
        self.panel_state.get() != PanelState::Minimized
            && self
                .ui
                .upgrade()
                .is_some_and(|ui| ui.window().is_visible() && !ui.window().is_minimized())
    }

    pub(super) fn focus_changed(self: &Rc<Self>, focused: bool) {
        let Some(ui) = self.ui.upgrade().filter(|ui| ui.window().is_visible()) else {
            return;
        };
        if !focused && ui.get_level_draft().dragging {
            ui.set_level_draft(Default::default());
        }
        if focused {
            if self.panel_state.replace(PanelState::Normal) == PanelState::Minimized {
                ui.window().set_minimized(false);
                self.paint();
                self.resume_panel(&ui);
            }
        } else if self.panel_state.get() == PanelState::Minimized
            || ui.window().is_minimized()
            || ui
                .window()
                .with_winit_window(|native| native.is_minimized())
                == Some(Some(true))
        {
            self.minimized();
        } else if ui.get_tray() && !ui.get_pinned() {
            // Native permission prompts temporarily take focus. Keep the
            // panel until the request settles or focus returns.
            if matches!(self.flight.get(), Flight::Authorizing | Flight::Writing) {
                self.panel_state.set(PanelState::DismissWhenIdle);
                return;
            }
            self.hide_panel();
        }
    }

    fn minimized(&self) {
        if self.panel_state.replace(PanelState::Minimized) != PanelState::Minimized {
            self.history.borrow_mut().interrupt();
        }
    }

    pub(super) fn settle_focus(&self, ui: &Flyout) {
        if ui.window().is_minimized() {
            self.minimized();
        } else if self.flight.get() == Flight::Idle
            && self.panel_state.get() == PanelState::DismissWhenIdle
        {
            self.panel_state.set(PanelState::Normal);
            if ui.get_tray()
                && !ui.get_pinned()
                && !ui.get_busy()
                && !ui.get_modal()
                && ui.get_active_error().is_empty()
                && ui.get_connection_error().is_empty()
            {
                let message = ui.get_message();
                if !message.is_empty() {
                    self.unread_success.replace(Some(message.to_string()));
                }
                self.conceal(ui);
            }
        }
    }

    pub(super) fn dismiss_panel(self: &Rc<Self>, close: bool) {
        if self.tray.borrow().is_none() || close && !self.config.borrow().ui.close_to_tray {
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
        match self.flight.get() {
            Flight::Reading => {
                self.flight.set(Flight::Idle);
                if let Some(job) = self.read_abort.take() {
                    job.abort();
                }
            }
            Flight::StartQueued => self.flight.set(Flight::Poll),
            Flight::Poll if !self.writing() => {
                self.queued.take();
            }
            _ => {}
        }
        if !self.writing()
            && self.flight.get() != Flight::Authorizing
            && !self.updater.replacing.get()
        {
            panel.set_activity(Activity::Idle);
        }
        self.invalidate_review();
    }

    pub(super) fn hide_panel(self: &Rc<Self>) {
        let Some(panel) = self.ui.upgrade().filter(|p| p.window().is_visible()) else {
            return;
        };
        self.conceal(&panel);
        self.schedule();
    }

    fn conceal(&self, panel: &Flyout) {
        self.panel_state.set(PanelState::Normal);
        self.history.borrow_mut().interrupt();
        self.cancel_reads(panel);
        // Browsing a receipt should not lock the native menu after dismissal.
        // An unacknowledged failure or pending change must survive reopening.
        if panel.get_result_view() == ResultView::History {
            panel.set_result_view(ResultView::Closed);
        }
        panel.set_decision(Decision::None);
        panel.set_exit_warning(Default::default());
        self.feedback.stop();
        panel.set_message("".into());
        let _ = panel.hide();
        // Keep drafts in memory only. A fresh preview is required on return.
        let resume = self.edited(panel)
            || panel.get_page() == "updates"
                && (panel.get_unsaved_proxy() || self.updater.manual_in_progress())
            || panel.get_page() == "share"
                && (panel.get_share_editing()
                    || self.share.has_draft(panel)
                    || self.share.export_in_progress());
        if !resume {
            if self.editing.borrow().is_some() {
                self.dismiss();
            }
            self.trail.borrow_mut().clear();
            panel.set_page("overview".into());
            panel.invoke_reset_home();
            self.share.leave(panel);
        }
        panel.set_pinned(false);
        panel.set_expanded(false);
    }

    pub(super) fn show_panel(self: &Rc<Self>, from_tray: bool) -> Result<(), PlatformError> {
        let Some(ui) = self.ui.upgrade() else {
            return Ok(());
        };
        let previous = self.panel_state.replace(PanelState::Normal);
        let restoring = ui.window().is_minimized() || previous == PanelState::Minimized;
        if ui.window().is_minimized() {
            ui.window().set_minimized(false);
        }
        if ui.window().is_visible() {
            ui.window().with_winit_window(|native| {
                if restoring && native.is_minimized() == Some(true) {
                    native.set_minimized(false);
                }
                native.focus_window();
            });
            if !restoring {
                return Ok(());
            }
            self.paint();
        } else {
            self.anchor.reset(from_tray && ui.get_tray());
            self.paint();
            self.anchor.prepare(&ui);
            ui.show()?;
        }
        self.resume_panel(&ui);
        Ok(())
    }

    fn resume_panel(self: &Rc<Self>, ui: &Flyout) {
        // A live undo strip already explains the result. After expiry the
        // original receipt still gives feedback on the first reopening.
        if let Some(message) = self.unread_success.take()
            && ui.get_undo_change().kind.is_empty()
        {
            self.notify_success(ui, &message);
        }
        if self.flight.get() == Flight::Idle {
            self.send(Request::new(Action::Status));
        }
    }

    pub(super) fn dialog(&self) -> bool {
        self.ui.upgrade().is_some_and(|ui| ui.get_modal())
    }

    pub(super) fn edited(&self, ui: &Flyout) -> bool {
        self.editing
            .borrow()
            .as_ref()
            .is_some_and(|edit| edit.changed(ui))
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
                self.editing
                    .replace(Some(Editing::begin(ui, Draft::Profile(draft))));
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
        if matches!(&action, Action::ProfileImport { .. })
            || matches!(&action, Action::RuleSave { .. } if !view::automation::is_toggle(state, &action))
            || matches!(&action, Action::Set { change } if change.value.is_null())
        {
            match Draft::open(&ui, state, action) {
                Ok(draft) => {
                    self.editing.replace(Some(Editing::begin(&ui, draft)));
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
        if ui.get_busy() || ui.get_deciding() || !ui.get_online() || ui.get_has_preview() {
            return;
        }
        let (editing, snapshot) = (self.editing.borrow(), self.snapshot.borrow());
        let (Some(draft), Some(s)) = (editing.as_ref().map(|edit| &edit.draft), snapshot.as_ref())
        else {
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
            if !yes && ui.get_cancellable() && !self.writing() {
                self.cancel_reads(&ui);
                self.schedule();
            }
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
        if ui.get_inspecting() {
            ui.set_gpu_clients(Default::default());
            return;
        }
        if ui.get_showing_result() {
            ui.set_result_view(ResultView::Closed);
            return;
        }
        let decision = ui.get_decision();
        if decision != Decision::None {
            ui.set_decision(Decision::None);
            if yes {
                self.accept_decision(&ui, decision);
            }
            return;
        }
        if !ui.get_has_preview() {
            if !yes {
                if self
                    .editing
                    .borrow()
                    .as_ref()
                    .is_some_and(|edit| edit.confirm_discard(&ui))
                {
                    ui.set_decision(Decision::Discard);
                } else {
                    self.dismiss();
                    self.paint();
                }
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
            ui.set_plan(Default::default());
            ui.set_levels(Default::default());
            ui.set_graphics_review(Default::default());
            ui.set_gpu_clients(Default::default());
            ui.set_confirmable(false);
            ui.set_curve("".into());
            ui.set_points(Default::default());
        }
    }

    pub(super) fn dismiss(&self) {
        self.invalidate_review();
        self.editing.take();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_decision(Decision::None);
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

pub(super) fn tray_image(light: bool) -> Result<Image, PlatformError> {
    // A native tray host consumes pixel data, not the desktop theme's SVG brush.
    let svg = include_str!("assets/branding/owls-symbolic.svg")
        .replace("currentColor", if light { "#192536" } else { "#F2F3F4" });
    Image::load_from_svg_data(svg.as_bytes())
        .map_err(|_| PlatformError::Other("Cannot load Owls tray icon".into()))
}

impl App {
    /// The tray is optional and may come and go independently of the window.
    /// Keep the existing window and all of its navigation and editor state.
    pub(super) fn set_tray_host(
        self: &Rc<Self>,
        ui: &Flyout,
        available: bool,
    ) -> Result<(), PlatformError> {
        if available == self.tray.borrow().is_some() {
            return Ok(());
        }
        if !available {
            // Restore the window before releasing the last Slint surface.
            // Dropping the tray first would end the event loop.
            if !ui.window().is_visible() && !self.updater.replacing.get() {
                self.show_panel(false)?;
            }
            ui.set_tray(false);
            if let Some(tray) = self.tray.take() {
                let _ = tray.hide();
            }
            return Ok(());
        }

        let tray = Tray::new()?;
        tray.global::<Words>().on_localize(view::localize);
        #[cfg(windows)]
        let light = super::windows::light_taskbar().unwrap_or_default();
        #[cfg(target_os = "linux")]
        let light = false;
        tray.set_symbol(tray_image(light)?);
        #[cfg(windows)]
        self.light_taskbar.set(light);
        tray.set_has_result(!ui.get_last_change().status.is_empty());
        tray.set_shortcuts_locked(ui.get_lock_navigation());
        if let Some(state) = self.snapshot.borrow().as_ref() {
            view::quick::render_tray(&tray, ui, state);
        }
        bind_tray(self, ui, &tray);
        tray.show()?;
        self.tray.replace(Some(tray));
        ui.set_tray(true);
        Ok(())
    }
}

// Native menus can outlive the state in which they were opened. Check the
// flyout again after revealing it, before navigation or a hardware preview.
fn shortcut_panel(app: &Rc<App>) -> Option<Flyout> {
    let ui = app.ui.upgrade()?;
    if ui.get_lock_navigation() || app.updater.replacing.get() {
        return None;
    }
    app.show_panel(true).ok()?;
    (app.panel_visible() && !ui.get_lock_navigation()).then_some(ui)
}

fn bind_tray(app: &Rc<App>, ui: &Flyout, tray: &Tray) {
    let menu = tray.as_weak();
    ui.on_shortcuts_locked(move |locked| {
        if let Some(tray) = menu.upgrade() {
            tray.set_shortcuts_locked(locked);
        }
    });
    let weak = Rc::downgrade(app);
    tray.on_reveal(move || {
        let Some(app) = weak.upgrade() else { return };
        match app.show_panel(true) {
            Ok(()) => app.quick_controls(),
            Err(error) => eprintln!("Owls: {error}"),
        }
    });
    let weak = Rc::downgrade(app);
    tray.on_open_controls(move |kind, device| {
        let Some(app) = weak.upgrade() else { return };
        let Some(ui) = shortcut_panel(&app).filter(Flyout::get_online) else {
            return;
        };
        match kind.as_str() {
            "gpu_switch" => ui.invoke_navigate("gpu".into()),
            "profiles" | "automation" | "shortcuts" => ui.invoke_navigate(kind),
            _ => ui.invoke_locate(kind, device),
        }
    });
    let weak = Rc::downgrade(app);
    tray.on_last_change(move || {
        if let Some(app) = weak.upgrade()
            && let Some(ui) = shortcut_panel(&app)
            && !ui.get_last_change().status.is_empty()
        {
            ui.set_result_view(ResultView::History);
        }
    });
    let weak = Rc::downgrade(app);
    tray.on_quick(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.panel_visible() {
            app.hide_panel();
        } else if let Err(err) = app.show_panel(true) {
            eprintln!("Owls: {err}");
        }
    });
    let weak = Rc::downgrade(app);
    tray.on_submit(move |token| {
        if let Some(app) = weak.upgrade()
            && shortcut_panel(&app).is_some_and(|ui| ui.get_online())
        {
            app.submit(&token);
        }
    });
    let weak = Rc::downgrade(app);
    tray.on_quit(move || {
        if let Some(app) = weak.upgrade() {
            app.request_exit();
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
        if matches!(event, WindowEvent::RedrawRequested)
            && a.panel_state.get() == PanelState::Minimized
            && window.is_visible()
            && !window.is_minimized()
            && window.with_winit_window(|native| native.is_minimized()) != Some(Some(true))
        {
            // Taskbar restoration can redraw without taking keyboard focus.
            a.focus_changed(true);
        }
        match event {
            #[cfg(windows)]
            WindowEvent::ThemeChanged(_) => a.refresh_tray_theme(),
            // Slint updates its minimized flag after this resize callback.
            WindowEvent::Resized(size) if size.width == 0 || size.height == 0 => {
                a.minimized();
            }
            WindowEvent::RedrawRequested
            | WindowEvent::Resized(_)
            | WindowEvent::Moved(_)
            | WindowEvent::ScaleFactorChanged { .. }
                if window.is_visible()
                    && match event {
                        WindowEvent::RedrawRequested => first,
                        WindowEvent::Resized(_) => true,
                        _ => !first,
                    } =>
            {
                let Some(panel) = a.ui.upgrade() else {
                    return EventResult::Propagate;
                };
                let changed = !first && panel.get_pinned() && a.anchor.refresh(&panel);
                if (changed || first || matches!(event, WindowEvent::Resized(_)))
                    && a.anchor.place(&panel, first)
                {
                    placed = Some(epoch);
                }
            }
            WindowEvent::Focused(true) => {
                focused = true;
                a.focus_changed(true);
            }
            WindowEvent::Focused(false) if focused => {
                focused = false;
                a.focus_changed(false);
            }
            _ => {}
        }
        EventResult::Propagate
    });
    let a = app.clone();
    panel.on_processes(move || {
        let Some(ui) = a.ui.upgrade() else { return };
        if !ui.get_can_inspect() || ui.get_busy() || !ui.get_online() {
            return;
        }
        if ui.get_inspect_blocker() {
            a.invalidate_review();
            ui.set_result_view(ResultView::Closed);
            ui.set_error("".into());
        } else if ui.get_modal() && !ui.get_inspecting() {
            return;
        }
        a.send(Request::new(Action::GpuProcesses));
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
