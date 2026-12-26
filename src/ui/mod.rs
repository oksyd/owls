use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use crate::core::{Action, Request, Response, Snapshot};
use slint::{ComponentHandle, SharedString, Timer, TimerMode};
use tokio::runtime::{Builder, Handle};

use history::History;
use requests::Flight;
use settings::Settings;
use view::model;

mod card;
mod directory;
mod editor;
mod exit;
mod flyout;
mod fonts;
mod history;
mod instance;
mod levels;
mod placement;
mod profiles;
mod receipt;
mod requests;
mod review;
mod service;
mod session;
mod settings;
mod share;
mod state;
mod tuning;
mod updates;
mod view;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::graphical_session;
slint::include_modules!();

struct App {
    ui: slint::Weak<Flyout>,
    tray: Option<slint::Weak<Tray>>,
    anchor: placement::Anchor,
    panel_epoch: Cell<u64>,
    runtime: Handle,
    config: RefCell<Settings>,
    updater: updates::Updater,
    share: Rc<share::Session>,
    trail: RefCell<Vec<(SharedString, Target, f32)>>,
    inventory: RefCell<state::Inventory>,
    snapshot: RefCell<Option<Snapshot>>,
    history: RefCell<History>,
    minutes: Cell<u64>,
    quick_levels: levels::Quick,
    pending: RefCell<Option<Request>>,
    editing: RefCell<Option<editor::Draft>>,
    queued: RefCell<Option<Request>>,
    unread_success: RefCell<Option<String>>,
    flight: Cell<Flight>,
    timer: Timer,
    feedback: Timer,
    recheck: Timer,
}

impl App {
    fn new(ui: &Flyout, tray: Option<&Tray>, runtime: Handle, config: Settings) -> Rc<Self> {
        Rc::new(Self {
            ui: ui.as_weak(),
            tray: tray.map(Tray::as_weak),
            anchor: placement::Anchor::default(),
            panel_epoch: Cell::default(),
            runtime,
            config: RefCell::new(config),
            updater: updates::Updater::default(),
            share: Rc::default(),
            trail: RefCell::default(),
            inventory: RefCell::default(),
            snapshot: RefCell::default(),
            history: RefCell::default(),
            minutes: Cell::new(1),
            quick_levels: Default::default(),
            pending: RefCell::default(),
            unread_success: RefCell::default(),
            flight: Cell::default(),
            queued: RefCell::default(),
            editing: RefCell::default(),
            timer: Timer::default(),
            feedback: Timer::default(),
            recheck: Timer::default(),
        })
    }

    fn preferences(&self) -> Result<(), slint::SelectBundledTranslationError> {
        if let Some(ui) = self.ui.upgrade() {
            let config = self.config.borrow();
            let prefs = &config.ui;
            view::shortcuts::install(&ui, &config.shortcuts);
            ui.set_theme(prefs.theme.as_str().into());
            ui.set_start_minimized(prefs.start_minimized);
            ui.set_language(prefs.language.as_str().into());
            ui.set_close_to_tray(prefs.close_to_tray);
            ui.set_app_version(env!("CARGO_PKG_VERSION").into());
            ui.set_check_updates(config.privacy.check_updates);
            let keep_draft = ui.get_unsaved_proxy();
            if updates::validate_proxy(&config.network.http_proxy).is_ok() {
                ui.set_http_proxy(config.network.http_proxy.as_str().into());
            } else {
                // Do not echo a malformed proxy containing credentials from disk.
                ui.set_http_proxy("http://".into());
                ui.set_update_error("proxy".into());
            }
            if !keep_draft {
                ui.set_proxy_draft(ui.get_http_proxy());
            }
            let lang = if prefs.language == "system" {
                crate::i18n::system_language()
            } else {
                &prefs.language
            };
            slint::select_bundled_translation(lang)?;
            crate::i18n::select(lang);
            if let (Some(tray), Some(snapshot)) = (
                self.tray.as_ref().and_then(slint::Weak::upgrade),
                self.snapshot.borrow().as_ref(),
            ) {
                view::quick::render_tray(&tray, &ui, snapshot);
            }
        }
        Ok(())
    }

    fn save_preferences(
        self: &Rc<Self>,
        key: &str,
        write: impl FnOnce(&std::path::Path) -> settings::Result<Settings>,
    ) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.dialog() || self.updater.replacing.get() {
            return;
        }
        match settings::path().and_then(|path| write(&path)) {
            Ok(next) => {
                ui.set_settings_failed(false);
                let previous = self.config.replace(next);
                self.update_settings(&ui, previous, key);
                if let Err(e) = self.preferences() {
                    ui.set_error(e.to_string().into());
                } else {
                    ui.set_error("".into());
                    self.paint();
                    self.notify_success(&ui, "OK");
                }
            }
            Err(_) => {
                if settings::load().is_err() {
                    ui.set_settings_failed(true);
                }
                if matches!(key, "http_proxy" | "check_updates") {
                    ui.set_update_error("config".into());
                } else {
                    ui.set_error("settings_write_error".into());
                }
            }
        }
    }

    fn paint(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        if let Some(snapshot) = self.snapshot.borrow().as_ref() {
            view::render(
                &ui,
                snapshot,
                &ui.get_page(),
                &self.history.borrow(),
                self.minutes.get(),
            );
        } else {
            ui.set_online(false);
            ui.set_connecting(ui.get_connection_error().is_empty());
            ui.set_pages(Default::default());
            ui.set_sections(Default::default());
            if !matches!(
                ui.get_page().as_str(),
                "settings" | "updates" | "shortcuts" | "about"
            ) && !self.dialog()
                && !self.share.has_draft(&ui)
            {
                ui.set_page("overview".into());
            }
        }
        ui.set_draft_blocked(self.editing.borrow().as_ref().is_some_and(|draft| {
            self.snapshot
                .borrow()
                .as_ref()
                .is_none_or(|s| !draft.connected(s))
        }));
        if ui.get_page() == "share" {
            self.share.refresh(self, &ui);
        } else {
            self.share.clear(&ui);
        }
        if ui.get_page() == "overview" {
            ui.set_expanded(false);
            ui.set_target(Default::default());
            self.trail.borrow_mut().clear();
        }
    }

    fn visit(self: &Rc<Self>, page: SharedString, target: Target, restore: Option<f32>) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.dialog() || ui.get_busy() || ui.get_page() == page {
            return;
        }
        if restore.is_none() {
            self.trail
                .borrow_mut()
                .push((ui.get_page(), ui.get_target(), ui.get_scroll_offset()));
        }
        if page == "settings" {
            refresh_login(&ui);
        }
        ui.set_target(target);
        ui.set_returning(restore.is_some());
        ui.set_resume_offset(restore.unwrap_or_default());
        ui.set_page(page);
        self.paint();
        self.schedule();
    }

    fn back(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.dialog() {
            self.answer(false);
        } else if ui.get_page() == "share" && ui.get_share_editing() {
            ui.set_share_editing(false);
        } else if ui.get_page() == "overview" {
            self.dismiss_panel(false);
        } else if !ui.get_busy() {
            let (previous, target, offset) = self
                .trail
                .borrow_mut()
                .pop()
                .unwrap_or_else(|| ("overview".into(), Target::default(), 0.));
            self.visit(previous, target, Some(offset));
        }
    }

    fn notify_success(&self, ui: &Flyout, message: &str) {
        if !ui.window().is_visible() {
            self.unread_success.replace(Some(message.to_owned()));
            return;
        }
        ui.set_message(message.into());
        let panel = self.ui.clone();
        self.feedback.start(
            TimerMode::SingleShot,
            Duration::from_millis(1900),
            move || {
                if let Some(panel) = panel.upgrade() {
                    panel.set_message("".into());
                }
            },
        );
    }
}

fn refresh_login(ui: &Flyout) {
    let state = settings::login_enabled();
    ui.set_login_available(state.is_ok());
    ui.set_launch_at_login(state.unwrap_or(false));
}

fn refresh_change(action: &Action) -> bool {
    matches!(action, Action::Set{change} if change.kind=="display_refresh_rate")
}

fn session_change(state: &Snapshot, action: &Action) -> bool {
    let (Action::Set { change } | Action::FirmwareGraphics { change }) = action else {
        return false;
    };
    state.capabilities.iter().any(|cap| {
        cap.kind == change.kind
            && Some(&cap.device) == change.device.as_ref()
            && view::session_control(state, cap)
    })
}

#[cfg(target_os = "linux")]
pub(crate) fn graphical_session() -> bool {
    ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

pub(crate) fn run(force_show: bool) -> Result<(), Box<dyn std::error::Error>> {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let Some(instance) = runtime.block_on(instance::acquire())? else {
        return Ok(());
    };
    let prepare_hidden = placement::setup()?;
    let ui = view::new_flyout()?;
    let handle = runtime.handle().clone();
    if prepare_hidden {
        // Slint registers a tray item as soon as it is constructed. Make the
        // hidden native window ready before an immediate click can reach it.
        use slint::winit_030::WinitWindowAccessor;
        let panel = ui.clone_strong();
        let session = Rc::new(Cell::new(None));
        let result = session.clone();
        slint::spawn_local(async move {
            let ready = panel.window().winit_window().await;
            let startup = match ready {
                Ok(_) => start(&panel, handle, instance, force_show),
                Err(err) => Err(err.into()),
            };
            if startup.is_err() {
                let _ = slint::quit_event_loop();
            }
            result.set(Some(startup));
        })?;
        slint::run_event_loop()?;
        session.take().transpose()?;
    } else {
        // Native Wayland creates a window only after show() is called.
        let _tray = start(&ui, handle, instance, force_show)?;
        slint::run_event_loop()?;
    }
    Ok(())
}

fn start(
    ui: &Flyout,
    handle: Handle,
    instance: instance::Instance,
    force_show: bool,
) -> Result<Option<Tray>, Box<dyn std::error::Error>> {
    let has_tray = instance.has_tray;
    let tray = has_tray.then(Tray::new).transpose()?;
    if let Some(tray) = &tray {
        tray.global::<Words>().on_localize(view::localize);
        tray.set_symbol(flyout::tray_image()?);
    }
    ui.set_tray(has_tray);
    let config = settings::load().unwrap_or_else(|error| {
        eprintln!(
            "{}: {}",
            crate::i18n::text("Owls settings", "Owls 设置"),
            crate::i18n::message(&error.to_string())
        );
        ui.set_settings_failed(true);
        Settings::default()
    });
    let minimized = config.ui.start_minimized && has_tray;
    let app = App::new(ui, tray.as_ref(), handle, config);
    app.preferences()?;
    app.paint();
    bind(ui, tray.as_ref(), &app)?;
    instance.listen(&app)?;
    if force_show || !minimized {
        app.show_panel(false)?;
    }
    if app.flight.get() == Flight::Idle {
        app.send(Request::new(Action::Status));
    }
    // Send the updater's acknowledgement only after the window and tray are
    // initialized and this event loop can actually dispatch callbacks.
    slint::invoke_from_event_loop(|| {
        updates::acknowledge_startup();
        #[cfg(windows)]
        windows::detach_private_console();
    })?;
    Ok(tray)
}

fn bind(ui: &Flyout, tray: Option<&Tray>, app: &Rc<App>) -> Result<(), slint::PlatformError> {
    flyout::bind_panel(app, ui);
    levels::bind(app, ui);
    service::bind(app, ui);
    updates::bind(app, ui);
    share::bind(app, ui);
    ui.set_transitions(true);
    if let Some(tray) = tray {
        flyout::bind(app, tray);
        let a = app.clone();
        tray.on_submit(move |token| {
            if a.show_panel(true).is_ok() && a.panel_visible() {
                a.submit(&token);
            }
        });
        let a = app.clone();
        tray.on_quit(move || a.request_exit());
        tray.show()?;
    }
    let a = app.clone();
    ui.on_navigate(move |page| a.visit(page, Target::default(), None));
    let a = app.clone();
    ui.on_locate(move |kind, device| {
        a.visit(
            view::capability_page(&kind).into(),
            Target { kind, device },
            None,
        );
    });
    let a = app.clone();
    ui.on_back(move || a.back());
    let a = app.clone();
    ui.on_select(move |id| {
        if let Some(s) = a.snapshot.borrow().as_ref() {
            a.history.borrow_mut().select(&id, &s.sensors);
        }
        if a.ui.upgrade().is_some_and(|u| u.get_page() == "monitoring") {
            a.paint();
        } else {
            a.visit("monitoring".into(), Target::default(), None);
        }
    });
    let a = app.clone();
    ui.on_range(move |minutes| {
        a.minutes.set(minutes.clamp(1, 60) as u64);
        a.paint();
    });
    let a = app.clone();
    ui.on_configure(move |key, input| {
        if a.dialog() {
            return;
        }
        let Some(ui) = a.ui.upgrade() else { return };
        if key == "launch_at_login" {
            if ui.get_page() != "settings" || !ui.get_login_available() || a.updater.replacing.get()
            {
                return;
            }
            let Ok(enabled) = input.parse::<bool>() else {
                return;
            };
            let result = settings::set_login_enabled(enabled);
            refresh_login(&ui);
            if result.is_err() || !ui.get_login_available() || ui.get_launch_at_login() != enabled {
                ui.set_error("login_error".into());
            } else {
                ui.set_error("".into());
                a.notify_success(&ui, "OK");
            }
            return;
        }
        if key == "http_proxy" && updates::validate_proxy(input.trim()).is_err() {
            ui.set_update_error("proxy".into());
            return;
        }
        a.save_preferences(&key, |p| settings::update(p, &key, &input));
    });
    let a = app.clone();
    ui.on_arrange(move |key, action| {
        let Some(ui) = a.ui.upgrade() else { return };
        if ui.get_page() == "shortcuts"
            && let Some(next) = view::shortcuts::edit(&ui, &key, &action)
        {
            a.save_preferences("shortcuts", |path| settings::arrange(path, &next));
        }
    });
    let a = app.clone();
    ui.on_recover_settings(move || {
        if a.ui
            .upgrade()
            .is_some_and(|ui| ui.get_settings_failed() && ui.get_page() == "settings")
        {
            a.save_preferences("recover", settings::recover);
        }
    });
    let a = app.clone();
    ui.on_submit(move |token| a.submit(&token));
    #[cfg(windows)]
    {
        let a = app.clone();
        ui.on_authorize_controls(move || {
            let Some(panel) = a.ui.upgrade() else { return };
            if a.dialog() || panel.get_busy() || !panel.get_can_elevate_controls() {
                return;
            }
            if panel.get_unsaved_proxy() {
                a.visit("updates".into(), Target::default(), None);
                panel.set_error("proxy_first".into());
                return;
            }
            if a.unsaved(&panel) || panel.get_exporting() || a.updater.replacing.get() {
                return;
            }
            let previous = a.flight.replace(Flight::Authorizing);
            let result = windows::relaunch_for_controls();
            a.flight.set(previous);
            match result {
                Ok(()) => {
                    let _ = slint::quit_event_loop();
                }
                Err(_) => panel.set_error("Owls could not reopen as administrator".into()),
            }
        });
    }
    let a = app.clone();
    ui.on_finish_edit(move || a.finish_edit());
    let a = app.clone();
    ui.on_copy_profile(move || {
        let Some(ui) = a.ui.upgrade() else { return };
        let editing = a.editing.borrow();
        let Some(editor::Draft::Profile(draft)) = editing.as_ref() else {
            return;
        };
        match draft.compose(&ui.get_edit_fields().value).and_then(|p| {
            toml::to_string_pretty(&p).map_err(|_| "Cannot encode profile".to_string())
        }) {
            Ok(text) => a.share.copy_profile(&a, &ui, text),
            Err(e) => ui.set_validation_error(e.into()),
        }
    });
    let a = app.clone();
    ui.on_rescan(move || {
        if a.dialog()
            && !a
                .ui
                .upgrade()
                .is_some_and(|ui| ui.get_draft_blocked() && !ui.get_quitting())
        {
            return;
        }
        a.send(Request::new(Action::Probe));
    });
    let a = app.clone();
    ui.on_tune(move |index, settled| a.tune(index, settled));
    let a = app.clone();
    ui.on_answer(move |yes| a.answer(yes));
    Ok(())
}

#[cfg(test)]
mod fixture;
#[cfg(test)]
mod quick_tests;
#[cfg(test)]
mod tests;
