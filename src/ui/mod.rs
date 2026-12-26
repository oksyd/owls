use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use crate::core::{Action, Request, Response, Snapshot, profile::Profile, safety};
use slint::{ComponentHandle, SharedString, Timer, TimerMode};
use tokio::runtime::{Builder, Handle};

use history::History;
use settings::Settings;
use view::model;

mod card;
mod directory;
mod flyout;
mod fonts;
mod history;
mod placement;
mod settings;
mod share;
mod updates;
mod view;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::graphical_session;
slint::include_modules!();

// A Windows service snapshot can arrive without desktop data when a local
// query times out. Preserve only the row, never a level or a write target.
#[cfg(any(windows, test))]
fn keep_panel_row(previous: &Snapshot, state: &mut Snapshot) {
    if state.simulated
        || previous.simulated
        || state.device.kind != "laptop"
        || previous.device.vendor != state.device.vendor
        || previous.device.model != state.device.model
        || previous.motherboard != state.motherboard
        || state
            .capabilities
            .iter()
            .any(|c| c.kind == "display_brightness")
    {
        return;
    }
    let panel = crate::providers::generic::unavailable_panel();
    if previous
        .capabilities
        .iter()
        .any(|c| c.id == panel.id && c.source == panel.source)
    {
        state.capabilities.push(panel);
    }
}

struct App {
    ui: slint::Weak<Flyout>,
    tray: Option<slint::Weak<Tray>>,
    anchor: placement::Anchor,
    panel_epoch: Cell<u64>,
    runtime: Handle,
    config: RefCell<Settings>,
    updater: updates::Updater,
    share: Rc<share::Session>,
    trail: RefCell<Vec<SharedString>>,
    snapshot: RefCell<Option<Snapshot>>,
    history: RefCell<History>,
    minutes: Cell<u64>,
    pending: RefCell<Option<Request>>,
    editing: RefCell<Option<Action>>,
    queued: RefCell<Option<Request>>,
    dialog: Cell<bool>,
    active: Cell<bool>,
    timer: Timer,
    feedback: Timer,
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
            snapshot: RefCell::default(),
            history: RefCell::default(),
            minutes: Cell::new(1),
            pending: RefCell::default(),
            dialog: Cell::default(),
            active: Cell::default(),
            queued: RefCell::default(),
            editing: RefCell::default(),
            timer: Timer::default(),
            feedback: Timer::default(),
        })
    }

    fn preferences(&self) -> Result<(), slint::SelectBundledTranslationError> {
        if let Some(ui) = self.ui.upgrade() {
            let config = self.config.borrow();
            let prefs = &config.ui;
            ui.set_theme(prefs.theme.as_str().into());
            ui.set_start_minimized(prefs.start_minimized);
            ui.set_language(prefs.language.as_str().into());
            ui.set_close_to_tray(prefs.close_to_tray);
            ui.set_app_version(env!("CARGO_PKG_VERSION").into());
            ui.set_check_updates(config.privacy.check_updates);
            if updates::validate_proxy(&config.network.http_proxy).is_ok() {
                ui.set_http_proxy(config.network.http_proxy.as_str().into());
            } else {
                // Do not echo a malformed proxy containing credentials from disk.
                ui.set_http_proxy("http://".into());
                ui.set_update_error("proxy".into());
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
                view::render_tray(&tray, snapshot);
            }
        }
        Ok(())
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
            ui.set_connecting(ui.get_error().is_empty());
            ui.set_pages(Default::default());
            ui.set_sections(Default::default());
            if ui.get_page() != "settings" {
                ui.set_page("overview".into());
            }
        }
        if ui.get_page() == "share" {
            self.share.refresh(self, &ui);
        } else {
            self.share.clear(&ui);
        }
        if ui.get_page() == "overview" {
            ui.set_expanded(false);
            self.trail.borrow_mut().clear();
        }
    }

    fn visit(self: &Rc<Self>, page: SharedString, returning: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.dialog.get() || ui.get_busy() || ui.get_page() == page {
            return;
        }
        if !returning {
            self.trail.borrow_mut().push(ui.get_page());
        }
        ui.set_returning(returning);
        ui.set_page(page);
        self.paint();
        self.schedule();
    }

    fn back(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.dialog.get() {
            self.dismiss();
        } else if ui.get_page() == "overview" {
            self.dismiss_panel(false);
        } else if !ui.get_busy() {
            let previous = self
                .trail
                .borrow_mut()
                .pop()
                .unwrap_or_else(|| "overview".into());
            self.visit(previous, true);
        }
    }

    fn schedule(self: &Rc<Self>) {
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

    fn submit(self: &Rc<Self>, token: &str) {
        if self.dialog.get() {
            return;
        }
        if let Ok(action) = serde_json::from_str::<Action>(token) {
            if self
                .snapshot
                .borrow()
                .as_ref()
                .is_none_or(|s| s.service == "local" && !session_change(s, &action))
            {
                return;
            }
            let prompt = match &action {
                Action::ProfileImport { .. } => Some(("import", String::new(), None)),
                Action::Set { change } if change.value.is_null() => {
                    self.snapshot.borrow().as_ref().and_then(|s| {
                        s.capabilities
                            .iter()
                            .find(|c| {
                                c.kind == change.kind && Some(&c.device) == change.device.as_ref()
                            })
                            .map(|c| {
                                (
                                    change.kind.as_str(),
                                    if c.current.is_null() {
                                        String::new()
                                    } else {
                                        view::raw(&c.current)
                                    },
                                    Some(c.clone()),
                                )
                            })
                    })
                }
                _ => None,
            };
            if let Some((key, value, cap)) = prompt
                && let Some(ui) = self.ui.upgrade()
            {
                let range = cap.as_ref().and_then(|cap| {
                    view::power_range(&ui, cap).map(|range| {
                        format!(
                            "{}   ·   {range}",
                            ui.global::<Words>()
                                .invoke_title(cap.device.as_str().into())
                        )
                    })
                });
                ui.set_editor_prompt(range.unwrap_or_default().into());
                ui.set_editor(key.into());
                ui.set_initial_value(value.into());
                ui.set_validation_error("".into());
                self.editing.replace(Some(action));
                self.dialog.set(true);
                return;
            }
            let mut request = Request::new(action);
            request.dry_run = !matches!(
                request.action,
                Action::ProfileShow { .. } | Action::CurveShow { .. }
            );
            self.send(request);
        }
    }

    fn finish_edit(self: &Rc<Self>, input: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let Some(mut action) = self.editing.borrow().clone() else {
            return;
        };
        let snapshot = self.snapshot.borrow();
        let Some(s) = snapshot.as_ref() else { return };
        let validation = match &mut action {
            Action::ProfileImport { toml } => {
                *toml = input.to_owned();
                Profile::parse(input).and_then(|p| p.plan(s)).map(|_| ())
            }
            Action::Set { change } => {
                change.value = if change.kind == "rgb_color" {
                    input.trim().into()
                } else {
                    serde_json::from_str(input).unwrap_or_default()
                };
                safety::prepare(s, change).map(|_| ())
            }
            _ => return,
        };
        if let Err(e) = validation {
            ui.set_validation_error(e.message.into());
            return;
        }
        self.dismiss();
        let mut request = Request::new(action);
        request.dry_run = true;
        self.send(request);
    }

    fn dismiss(&self) {
        self.dialog.set(false);
        self.pending.take();
        self.editing.take();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_preview("".into());
            ui.set_editor("".into());
            ui.set_initial_value("".into());
            ui.set_validation_error("".into());
            ui.set_confirmable(false);
            ui.set_curve("".into());
            ui.set_points(Default::default());
        }
    }

    fn send(self: &Rc<Self>, request: Request) {
        let Some(ui) = self.ui.upgrade() else { return };
        let poll = matches!(request.action, Action::Status);
        if !poll {
            self.feedback.stop();
            ui.set_message("".into());
        }
        if self.active.replace(true) {
            // A user may confirm a preview while a background read is in progress.
            // Keep exactly one user request and serialize it behind the read.
            if !poll && self.queued.borrow().is_none() {
                ui.set_busy(true);
                self.queued.replace(Some(request));
            }
            return;
        }
        self.timer.stop();
        if !poll {
            ui.set_busy(true);
            ui.set_error("".into());
        }
        #[cfg(not(windows))]
        use crate::client::call;
        #[cfg(windows)]
        use crate::client::tray_call as call;
        let outgoing = request.clone();
        #[cfg(target_os = "linux")]
        let outgoing = Request {
            interactive: true,
            ..outgoing
        };
        let job = self.runtime.spawn(call(
            outgoing,
            Duration::from_secs(if refresh_change(&request.action) {
                47
            } else {
                12
            }),
        ));
        let app = self.clone();
        let epoch = self.panel_epoch.get();
        // Only the Tokio task touches IPC. All component handles stay on the event loop.
        if let Err(e) = slint::spawn_local(async move {
            let response = job
                .await
                .unwrap_or_else(|_| Response::new(5, "IPC task stopped"));
            app.active.set(false);
            app.receive_for_epoch(epoch, request, response);
            if let Some(next) = app.queued.take() {
                app.send(next);
            } else {
                app.schedule();
            }
        }) {
            self.active.set(false);
            ui.set_busy(false);
            ui.set_error(e.to_string().into());
            self.schedule();
        }
    }

    fn receive_for_epoch(&self, epoch: u64, request: Request, response: Response) {
        // A hidden panel no longer has a reviewer for an incoming preview.
        // Already confirmed writes still need their final readback.
        if self.panel_epoch.get() != epoch && flyout::cancel_on_hide(&request) {
            if let Some(ui) = self.ui.upgrade() {
                ui.set_busy(false);
            }
        } else {
            self.receive(request, response);
        }
    }

    fn notify_success(&self, ui: &Flyout, message: &str) {
        if !ui.window().is_visible() {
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

    fn receive(&self, request: Request, mut response: Response) {
        let Some(ui) = self.ui.upgrade() else { return };
        let poll = matches!(request.action, Action::Status);
        let tray = self.tray.as_ref().and_then(|t| t.upgrade());
        ui.set_busy(false);
        if !response.success {
            ui.set_message("".into());
        }
        if let Some(s) = response.snapshot.as_mut() {
            #[cfg(any(windows, test))]
            if let Some(previous) = self.snapshot.borrow().as_ref() {
                keep_panel_row(previous, s);
            }
            #[cfg(windows)]
            ui.set_can_elevate_controls(
                !s.simulated
                    && crate::providers::generic::supported_laptop(s)
                    && crate::client::laptop::can_attach(s)
                    && !crate::ipc::session()
                    && crate::hal::win32::graphics::local_console()
                    && matches!(crate::hal::win32::elevated(), Ok(false)),
            );
            if self.snapshot.borrow().as_ref().is_none_or(|old| {
                old.device != s.device
                    || old.simulated != s.simulated
                    || (old.service == "local") != (s.service == "local")
            }) {
                self.history.replace(History::default());
                self.dismiss();
                self.queued.take();
                ui.set_error("".into());
                ui.set_message("".into());
            }
            if let Some(tray) = &tray {
                view::render_tray(tray, s);
            }
            if ui.window().is_visible() && !ui.window().is_minimized() {
                self.history.borrow_mut().push(s);
            }
        } else if poll || matches!(response.code, 5 | 8 | 9 | 12) {
            self.snapshot.take();
            self.dismiss();
            self.queued.take();
            ui.set_device("".into());
            ui.set_online(false);
            ui.set_local(false);
            ui.set_timestamp("".into());
            ui.set_rows(Default::default());
            ui.set_data(Default::default());
            ui.set_can_inspect(false);
            ui.set_readings(Default::default());
            ui.set_board(Default::default());
            ui.set_instruments(Default::default());
            ui.set_packs(Default::default());
            ui.set_lights(Default::default());
            ui.set_graph(Default::default());
            if let Some(tray) = &tray {
                tray.set_local(false);
                tray.set_summary("".into());
                tray.set_shortcuts(Default::default());
            }
        }
        let gpu_change = matches!(&request.action, Action::Set { change } | Action::FirmwareGraphics { change } if change.kind == "gpu_switch");
        let report = !response.success && (response.data.is_array() || gpu_change);
        if !response.success {
            ui.set_error(response.message.as_str().into());
        }
        if report
            || response.success
                && (request.dry_run
                    || matches!(
                        request.action,
                        Action::ProfileShow { .. }
                            | Action::CurveShow { .. }
                            | Action::GpuProcesses
                    ))
        {
            let revision = response
                .snapshot
                .as_ref()
                .filter(|s| s.service != "local" || session_change(s, &request.action))
                .map(|s| s.revision);
            let rate_change = refresh_change(&request.action)
                && response.snapshot.as_ref().is_some_and(|s| !s.simulated);
            let preview_matches = (!gpu_change || safety::valid_gpu_preview(&request, &response))
                && (!rate_change || safety::valid_refresh_preview(&request, &response));
            let confirmable =
                response.success && request.dry_run && revision.is_some() && preview_matches;
            self.pending.take();
            ui.set_confirmable(confirmable);
            ui.set_gpu_warning(gpu_change || matches!(
                response.data.as_array().map(Vec::as_slice), Some([row]) if row["kind"] == "gpu_switch"
            ));
            ui.set_risky(
                confirmable
                    && response.data.as_array().is_some_and(|changes| {
                        changes.iter().any(|c| {
                            c["pwm_points"].is_array()
                                || c["manual_only"] == true
                                || matches!(
                                    c["kind"].as_str(),
                                    Some("gpu_switch" | "firmware" | "display_refresh_rate")
                                )
                        })
                    }),
            );
            if matches!(request.action, Action::CurveShow { .. }) {
                view::curve(&ui, response.data.as_str().unwrap_or_default());
            } else {
                ui.set_curve("".into());
            }
            ui.set_preview(if matches!(request.action, Action::GpuProcesses) {
                flyout::process_list(&ui, &response).into()
            } else if response.success && !preview_matches {
                ui.global::<Words>().invoke_title(
                    if rate_change {
                        "refresh_preview_failed"
                    } else {
                        "gpu_preview_failed"
                    }
                    .into(),
                )
            } else {
                details(&response, &ui).into()
            });
            self.dialog.set(true);
            if confirmable {
                let mut confirm = Request::new(request.action);
                safety::firmware_graphics_request(&mut confirm, &response);
                confirm.confirmed = true;
                confirm.expected_revision = revision;
                self.pending.replace(Some(confirm));
            }
        } else if !poll && response.success {
            self.notify_success(&ui, &response.message);
        }
        if response.snapshot.is_some() {
            self.snapshot.replace(response.snapshot);
        }
        if ui.window().is_visible() && !ui.window().is_minimized() {
            self.paint();
        }
    }
}

fn refresh_change(action: &Action) -> bool {
    matches!(action, Action::Set{change} if change.kind=="display_refresh_rate")
}

fn session_change(state: &Snapshot, action: &Action) -> bool {
    #[cfg(any(windows, test))]
    if state.desktop_controls && !state.simulated && crate::client::laptop::request(action) {
        return true;
    }
    refresh_change(action)
        || matches!(action, Action::Set { change } if change.kind == "gpu_switch" && safety::desktop_rog(state))
        || matches!(action,Action::Set{change} if change.kind=="trackpoint_scroll" ||
            (matches!(change.kind.as_str(),"rgb_color"|"rgb_effect") && change.device.as_deref()==Some("motherboard")))
}

fn details(response: &Response, ui: &Flyout) -> String {
    let data = &response.data;
    let label = |key: &str| ui.global::<Words>().invoke_title(key.into());
    let name = |v: &serde_json::Value| label(&view::raw(v));
    if let Some(text) = data.as_str() {
        return text.to_owned();
    }
    if let Some(command) = data["command"].as_str() {
        return format!("{}    →    {}", label("automation"), label(command));
    }
    if let Some(profile) = data["name"].as_str() {
        return format!(
            "{}   ·   {profile}",
            label(if data["changes"].is_number() {
                "import"
            } else {
                "delete"
            })
        );
    }
    if data["alert"] == "test" {
        return label("test").to_string();
    }
    if let Some(changes) = data
        .as_array()
        .filter(|v| !v.is_empty() && v.iter().all(|c| c["kind"].is_string()))
    {
        return changes
            .iter()
            .map(|c| {
                let mut item = if c["kind"] == "gpu_switch" {
                    let display = |key: &str| {
                        if c["gpu_firmware"] == true {
                            label(key)
                        } else {
                            ui.global::<Words>().invoke_graphics(key.into())
                        }
                    };
                    let mode = |key: &str| display(c[key].as_str().unwrap_or("unknown"));
                    let mut lines = vec![
                        format!("{}    {}", label("gpu_active"), mode("previous")),
                        format!("{}    {}", label("gpu_request"), mode("desired")),
                    ];
                    if c["target"].is_string() {
                        lines.push(format!("{}    {}", label("gpu_target"), mode("target")));
                    }
                    if c["policy"].is_string() {
                        let next = if c["desired"] == "auto" {
                            "auto"
                        } else {
                            "manual"
                        };
                        lines.push(format!(
                            "{}    {} → {}",
                            label("gpu_policy"),
                            mode("policy"),
                            display(next)
                        ));
                    }
                    if c["desired"] == "auto" {
                        lines.push(label("gpu_auto").to_string());
                    }
                    if c["reboot"] == true && c["status"] == "preview" {
                        lines.push(label("gpu_restart").to_string());
                    }
                    lines.join("\n")
                } else {
                    let kind = name(&c["kind"]);
                    let target = if c["device"] == "system" {
                        kind.to_string()
                    } else if c["manual_only"] == true
                        && matches!(c["unit"].as_str(), Some("W" | "°C"))
                    {
                        name(&c["device"]).to_string()
                    } else if c["pwm_points"].is_array() {
                        format!("{}  ·  {kind}", name(&c["device"]))
                    } else {
                        format!("{}  ·  {kind}", view::raw(&c["device"]))
                    };
                    let value = |v: &serde_json::Value| {
                        if v.is_number()
                            && let Some(unit) = c["unit"].as_str().filter(|u| !u.is_empty())
                        {
                            format!("{v} {unit}").into()
                        } else if c["kind"] == "fan_curve"
                            && v.as_str().is_some_and(view::custom_curve)
                        {
                            view::raw(v).into()
                        } else {
                            name(v)
                        }
                    };
                    format!(
                        "{target}\n{}    →    {}",
                        value(&c["previous"]),
                        value(&c["desired"])
                    )
                };
                if let Some([start, end]) = c["thresholds"].as_array().map(Vec::as_slice) {
                    item.push_str(&format!(
                        "\n{}    {start} – {end}%",
                        label("battery_charge_threshold")
                    ));
                }
                if let Some(limit) = c["thresholds"].as_u64() {
                    item.push_str(&format!("\n{}    {limit}%", label("battery_charge_limit")));
                }
                if c["command"] == true {
                    item.push_str(&format!("\n{}", label("command_tip")));
                    if c["kind"] == "thermal_profile" {
                        item.push_str(&format!("\n{}", label("thermal_tip")));
                    }
                }
                if c["kind"] == "fan_mode" && c["desired"] == "custom" {
                    item.push_str(&format!("\n{}", label("fan_custom_tip")));
                }
                if c["driver_cached"] == true {
                    item.push_str(&format!("\n{}", label("cache_tip")));
                }
                if let Some(points) = c["pwm_points"].as_array() {
                    let list = points
                        .iter()
                        .map(|p| {
                            format!(
                                "{}°  {} → {}",
                                p["temperature_celsius"], p["previous"], p["desired"]
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("   ·   ");
                    item.push_str(&format!("\nPWM    {list}"));
                }
                if c["software_readback"] == true {
                    if c["kind"] == "rgb_color" {
                        item.push_str(&format!(
                            "\n{}    →    {}",
                            name(&c["previous_effect"]),
                            name(&c["desired_effect"])
                        ));
                    }
                    item.push_str(&format!("\n{}", label("aura_confirmation")));
                } else if let Some(hint) = c["confirmation"].as_str() {
                    item.push_str(&format!("\n{}", label(hint)));
                }
                if c["save_all_bios"] == true {
                    item.push_str(&format!("\n{}", label("bios_warning")));
                }
                if c["kind"] == "trackpoint_scroll" {
                    item.push_str(&format!("\n{}", label("kwin_persistence")));
                }
                if !response.success {
                    item.push_str(&format!(
                        "\n{}   ·   {}   {}",
                        name(&c["status"]),
                        name(&c["actual"]),
                        label(c["error"].as_str().unwrap_or_default())
                    ));
                }
                item
            })
            .collect::<Vec<_>>()
            .join("\n\n");
    }
    if data.is_null() {
        return label(&response.message).to_string();
    }
    serde_json::to_string_pretty(data).unwrap_or_else(|_| response.message.clone())
}

#[cfg(target_os = "linux")]
async fn tray_supported() -> Result<bool, crate::ipc::Error> {
    let session = zbus::Connection::session().await?;
    let bus = zbus::fdo::DBusProxy::new(&session).await?;
    Ok(bus
        .name_has_owner("org.kde.StatusNotifierWatcher".try_into()?)
        .await?)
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
    #[cfg(target_os = "linux")]
    let has_tray = runtime.block_on(async {
        matches!(
            tokio::time::timeout(Duration::from_millis(350), tray_supported()).await,
            Ok(Ok(true))
        )
    });
    #[cfg(windows)]
    let has_tray = true;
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
                Ok(_) => start(&panel, handle, has_tray, force_show),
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
        let _tray = start(&ui, handle, has_tray, force_show)?;
        slint::run_event_loop()?;
    }
    Ok(())
}

fn start(
    ui: &Flyout,
    handle: Handle,
    has_tray: bool,
    force_show: bool,
) -> Result<Option<Tray>, Box<dyn std::error::Error>> {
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
        ui.set_error(error.to_string().into());
        Settings::default()
    });
    let minimized = config.ui.start_minimized && has_tray;
    let app = App::new(ui, tray.as_ref(), handle, config);
    app.preferences()?;
    app.paint();
    bind(ui, tray.as_ref(), &app)?;
    if force_show || !minimized {
        app.show_panel(false)?;
    }
    #[cfg(windows)]
    windows::detach_private_console();
    if !app.active.get() {
        app.send(Request::new(Action::Status));
    }
    Ok(tray)
}

fn bind(ui: &Flyout, tray: Option<&Tray>, app: &Rc<App>) -> Result<(), slint::PlatformError> {
    flyout::bind_panel(app, ui);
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
        tray.on_quit(|| {
            let _ = slint::quit_event_loop();
        });
        tray.show()?;
    }
    let a = app.clone();
    ui.on_navigate(move |page| a.visit(page, false));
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
            a.visit("monitoring".into(), false);
        }
    });
    let a = app.clone();
    ui.on_range(move |minutes| {
        a.minutes.set(minutes.clamp(1, 60) as u64);
        a.paint();
    });
    let a = app.clone();
    ui.on_configure(move |key, input| {
        if a.dialog.get() {
            return;
        }
        let Some(ui) = a.ui.upgrade() else { return };
        if key == "http_proxy" && updates::validate_proxy(input.trim()).is_err() {
            ui.set_update_error("proxy".into());
            return;
        }
        match settings::path().and_then(|p| settings::update(&p, &key, &input)) {
            Ok(next) => {
                let previous = a.config.replace(next);
                a.update_settings(&ui, previous, &key);
                if let Err(e) = a.preferences() {
                    ui.set_error(e.to_string().into());
                } else {
                    ui.set_error("".into());
                    a.paint();
                    a.notify_success(&ui, "OK");
                }
            }
            Err(_) if matches!(key.as_str(), "http_proxy" | "check_updates") => {
                ui.set_update_error("config".into());
            }
            Err(e) => ui.set_error(e.to_string().into()),
        }
    });
    let a = app.clone();
    ui.on_submit(move |token| a.submit(&token));
    #[cfg(windows)]
    {
        let weak = ui.as_weak();
        ui.on_authorize_controls(move || {
            let Some(panel) = weak.upgrade() else { return };
            if panel.get_busy() || !panel.get_can_elevate_controls() {
                return;
            }
            match windows::relaunch_for_controls() {
                Ok(()) => {
                    let _ = slint::quit_event_loop();
                }
                Err(_) => panel.set_error("Owls could not reopen as administrator".into()),
            }
        });
    }
    let a = app.clone();
    ui.on_finish_edit(move |value| a.finish_edit(&value));
    let a = app.clone();
    ui.on_rescan(move || {
        if a.dialog.get() {
            return;
        }
        a.send(Request::new(Action::Probe));
    });
    let a = app.clone();
    ui.on_answer(move |yes| {
        let request = a.pending.take();
        a.dismiss();
        if let Some(request) = request
            && yes
        {
            a.send(request);
        }
    });
    Ok(())
}

#[cfg(test)]
mod fixture;
#[cfg(test)]
mod quick_tests;
#[cfg(test)]
mod tests;
