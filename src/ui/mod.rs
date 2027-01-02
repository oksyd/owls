use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use crate::core::{Action, Request, Response, Snapshot};
use slint::{ComponentHandle, Timer, TimerMode};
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
mod navigation;
mod placement;
mod plan;
mod processes;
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
    tray: RefCell<Option<Tray>>,
    #[cfg(windows)]
    light_taskbar: Cell<bool>,
    anchor: placement::Anchor,
    panel_epoch: Cell<u64>,
    panel_state: Cell<flyout::PanelState>,
    runtime: Handle,
    config: RefCell<Settings>,
    updater: updates::Updater,
    share: Rc<share::Session>,
    trail: RefCell<Vec<navigation::Location>>,
    inventory: RefCell<state::Inventory>,
    snapshot: RefCell<Option<Snapshot>>,
    history: RefCell<History>,
    minutes: Cell<u64>,
    quick_levels: levels::Quick,
    pending: RefCell<Option<Request>>,
    editing: RefCell<Option<editor::Editing>>,
    queued: RefCell<Option<Request>>,
    unread_success: RefCell<Option<String>>,
    flight: Cell<Flight>,
    read_abort: Cell<Option<tokio::task::AbortHandle>>,
    timer: Timer,
    feedback: Timer,
    recheck: Timer,
}

impl App {
    fn new(ui: &Flyout, runtime: Handle, config: Settings) -> Rc<Self> {
        Rc::new(Self {
            ui: ui.as_weak(),
            tray: RefCell::default(),
            #[cfg(windows)]
            light_taskbar: Cell::default(),
            anchor: placement::Anchor::default(),
            panel_epoch: Cell::default(),
            panel_state: Cell::default(),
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
            read_abort: Cell::default(),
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
            ui.set_run_as_admin(prefs.run_as_admin);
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
            if let (Some(tray), Some(snapshot)) =
                (self.tray.borrow().as_ref(), self.snapshot.borrow().as_ref())
            {
                view::quick::render_tray(tray, &ui, snapshot);
            }
        }
        Ok(())
    }

    fn save_preferences(
        self: &Rc<Self>,
        key: &str,
        write: impl FnOnce(&std::path::Path) -> settings::Result<Settings>,
    ) -> bool {
        let Some(ui) = self.ui.upgrade() else {
            return false;
        };
        if self.dialog() || self.updater.replacing.get() {
            return false;
        }
        match settings::path().and_then(|path| write(&path)) {
            Ok(next) => {
                let previous = self.config.replace(next);
                self.update_settings(&ui, previous, key);
                if let Err(e) = self.preferences() {
                    ui.set_error(e.to_string().into());
                } else {
                    ui.set_error("".into());
                    self.paint();
                    self.notify_success(&ui, "OK");
                }
                true
            }
            Err(_) => {
                if settings::load().is_err() {
                    self.settings_unavailable(&ui);
                }
                if matches!(key, "http_proxy" | "check_updates") {
                    ui.set_update_write_error(key.into());
                } else {
                    ui.set_error("settings_write_error".into());
                }
                false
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
            directory::render(&ui, None);
        }
        ui.set_draft_blocked(self.editing.borrow().as_ref().is_some_and(|edit| {
            self.snapshot
                .borrow()
                .as_ref()
                .is_none_or(|s| !edit.draft.connected(s))
        }));
        if ui.get_page() == "share" {
            self.share.refresh(self, &ui);
        } else {
            self.share.leave(&ui);
        }
        if ui.get_page() == "overview" {
            ui.set_expanded(false);
            ui.set_target(Default::default());
            self.trail.borrow_mut().clear();
        }
    }

    fn notify_success(&self, ui: &Flyout, message: &str) {
        if !self.panel_visible() {
            self.unread_success.replace(Some(message.to_owned()));
            return;
        }
        ui.set_message(message.into());
        let panel = self.ui.clone();
        self.feedback.start(
            TimerMode::SingleShot,
            Duration::from_millis(3500),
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
    let config = settings::load();
    // The updater needs this exact process to acknowledge startup. If UAC
    // is declined, keep this instance and open the tray with normal access.
    #[cfg(windows)]
    if config.as_ref().is_ok_and(|s| s.ui.run_as_admin)
        && !updates::replacement()
        && windows::relaunch_for_controls(force_show).is_ok()
    {
        return Ok(());
    }
    let prepare_hidden = placement::setup()?;
    let ui = view::new_flyout()?;
    #[cfg(windows)]
    ui.set_admin_startup_available(windows::local_desktop());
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
                Ok(_) => start(&panel, handle, instance, config, force_show),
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
        start(&ui, handle, instance, config, force_show)?;
        slint::run_event_loop()?;
    }
    Ok(())
}

fn start(
    ui: &Flyout,
    handle: Handle,
    instance: instance::Instance,
    config: settings::Result<Settings>,
    force_show: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let config = config.unwrap_or_else(|error| {
        eprintln!(
            "{}: {}",
            crate::i18n::text("Owls settings", "Owls 设置"),
            crate::i18n::message(&error.to_string())
        );
        ui.set_settings_failed(true);
        Settings::default()
    });
    let minimized = config.ui.start_minimized;
    let app = App::new(ui, handle, config);
    app.preferences()?;
    app.paint();
    bind(ui, &app);
    if instance.has_tray
        && let Err(error) = app.set_tray_host(ui, true)
    {
        tracing::warn!(%error, "Starting Owls without a tray icon");
    }
    instance.listen(&app)?;
    if force_show || !minimized || !ui.get_tray() {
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
    Ok(())
}

fn bind(ui: &Flyout, app: &Rc<App>) {
    flyout::bind_panel(app, ui);
    levels::bind(app, ui);
    service::bind(app, ui);
    updates::bind(app, ui);
    share::bind(app, ui);
    ui.set_transitions(true);
    navigation::bind(app, ui);
    let a = app.clone();
    ui.on_select(move |id| {
        let monitoring = a.ui.upgrade().is_some_and(|u| u.get_page() == "monitoring");
        if let Some(s) = a.snapshot.borrow().as_ref() {
            a.history.borrow_mut().select(&id, s, monitoring);
        }
        if monitoring {
            a.paint();
        } else {
            a.visit("monitoring".into(), Target::default());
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
        if key == "run_as_admin"
            && (ui.get_page() != "settings" || !ui.get_admin_startup_available())
        {
            return;
        }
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
    view::shortcuts::bind(ui, move |_, next| {
        a.save_preferences("shortcuts", |path| settings::arrange(path, next))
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
            if panel.get_can_elevate_controls() {
                a.request_restart(&panel, Decision::Elevate);
            }
        });
    }
    let a = app.clone();
    ui.on_finish_edit(move || a.finish_edit());
    let a = app.clone();
    ui.on_copy_profile(move || {
        let Some(ui) = a.ui.upgrade() else { return };
        let editing = a.editing.borrow();
        let Some(editor::Draft::Profile(draft)) = editing.as_ref().map(|edit| &edit.draft) else {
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
}

#[cfg(test)]
mod fixture;
#[cfg(test)]
mod quick_tests;
#[cfg(test)]
mod tests;
