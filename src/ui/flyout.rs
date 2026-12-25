//! Closing the popup invalidates its preview, including replies still in flight.
use super::{Action, App, Flyout, Request, Response, Tray, Words, view};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
use slint::{ComponentHandle, Image, PlatformError};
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
        if self.tray.is_some() && self.ui.upgrade().is_some_and(|ui| !ui.get_pinned()) {
            self.hide_panel();
        }
    }

    pub(super) fn dismiss_panel(self: &Rc<Self>, close: bool) {
        self.hide_panel();
        if self.tray.is_none() || close && !self.config.borrow().ui.close_to_tray {
            let _ = slint::quit_event_loop();
        }
    }

    pub(super) fn hide_panel(self: &Rc<Self>) {
        let Some(panel) = self.ui.upgrade().filter(|p| p.window().is_visible()) else {
            return;
        };
        self.panel_epoch.set(self.panel_epoch.get().wrapping_add(1));
        if self.queued.borrow().as_ref().is_some_and(cancel_on_hide) {
            self.queued.take();
            panel.set_busy(false);
        }
        self.dismiss();
        self.feedback.stop();
        panel.set_message("".into());
        let _ = panel.hide();
        self.trail.borrow_mut().clear();
        panel.set_page("overview".into());
        self.share.clear(&panel);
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
        if !self.active.get() {
            self.send(Request::new(Action::Status));
        }
        Ok(())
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
        if !a.dialog.get()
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
        slint::CloseRequestResponse::HideWindow
    });
}
