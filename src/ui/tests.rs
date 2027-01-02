//! Exercise the software renderer without a display, a bus or a graphics driver.
use std::rc::Rc;

use serde_json::json;
use slint::platform::{
    Platform, PlatformError, WindowAdapter,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};
use slint::{Model, Rgb8Pixel};

use super::*;
use crate::core::safety;

struct Headless(Cell<Option<Rc<MinimalSoftwareWindow>>>);
impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.take().expect("The tray must use only one window"))
    }
}

fn draw_panel(ui: &Flyout, window: &MinimalSoftwareWindow) -> Vec<Rgb8Pixel> {
    let width = ui.get_panel_width().round() as u32;
    assert_eq!(width, if ui.get_expanded() { 520 } else { 360 });
    let draw = |height: u32| {
        assert!(height > 0);
        window.set_size(slint::PhysicalSize::new(width, height));
        ui.window().request_redraw();
        let mut pixels = vec![Rgb8Pixel::default(); (width * height) as usize];
        assert!(window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, width as usize);
        }));
        pixels
    };
    // Conditional rows commit their height during layout. Resize the test
    // surface just as the native window does before sampling its bottom edge.
    let height = ui.get_panel_height().round() as u32;
    let mut pixels = draw(height);
    let measured = ui.get_panel_height().round() as u32;
    if measured != height {
        pixels = draw(measured);
        assert_eq!(ui.get_panel_height().round() as u32, measured);
    }
    assert!(pixels.iter().any(|p| *p != pixels[0]));
    pixels
}

fn check_overview_mode(ui: &Flyout, app: &App, mut state: Snapshot, history: &History) {
    view::render(ui, &state, "overview", history, 1);
    let mode = ui.get_data().mode;
    assert!(
        mode.choices
            .iter()
            .any(|c| c.label == "balanced" && c.selected)
    );
    let quiet = mode.choices.iter().find(|c| c.label == "quiet").unwrap();

    // Queue the preview behind a poll to inspect it without connecting to a service.
    app.snapshot.replace(Some(state.clone()));
    app.flight.set(super::Flight::Poll);
    ui.invoke_submit(quiet.token.clone());
    let request = app.queued.take().unwrap();
    assert!(request.dry_run && !request.confirmed);
    assert!(matches!(request.action, Action::Set { change }
        if change.kind == "performance_profile" && change.value == "quiet"));
    assert_eq!(ui.get_data().mode.value, "balanced");
    ui.set_activity(Activity::Idle);

    state.service = "local".into();
    app.snapshot.replace(Some(state.clone()));
    view::render(ui, &state, "overview", history, 1);
    assert_eq!(ui.get_data().mode.status, "read_only");
    assert_eq!(ui.get_data().mode.choices.row_count(), 0);
    ui.invoke_submit(quiet.token);
    assert!(app.queued.borrow().is_none());
    app.flight.set(super::Flight::Idle);
    app.snapshot.take();

    state
        .capabilities
        .retain(|c| c.kind != "performance_profile");
    view::render(ui, &state, "overview", history, 1);
    assert!(ui.get_data().mode.name.is_empty());
    assert_eq!(ui.get_data().mode.choices.row_count(), 0);
}

fn check_graphics(ui: &Flyout, app: &App, mut state: Snapshot, history: &History) {
    use crate::core::{Capability, Status};

    state.simulated = false;
    fixture::add_graphics(&mut state);
    view::render(ui, &state, "gpu", history, 1);
    assert_eq!(ui.get_data().graphics.policy, "manual");
    assert!(
        ui.get_rows()
            .iter()
            .any(|r| r.name == "gpu_dgpu_disable" && r.value == "enabled")
    );

    let blocked = "Wait for the discrete GPU to enter runtime suspend";
    state.capabilities.push(Capability {
        kind: "gpu_policy".into(),
        current: json!("auto"),
        condition: blocked.into(),
        status: Status::ReadOnly,
        ..Default::default()
    });
    view::render(ui, &state, "gpu", history, 1);
    let panel = ui.get_data().graphics;
    assert_eq!(panel.current, "hybrid");
    assert_eq!(panel.policy, "auto");
    assert_eq!(panel.condition, blocked);
    let manual = panel.choices.iter().find(|c| c.label == "hybrid").unwrap();
    assert!(!manual.selected);
    assert!(
        panel
            .choices
            .iter()
            .any(|c| c.label == "auto" && c.selected)
    );
    let mut request = Request::new(serde_json::from_str(&manual.token).unwrap());
    request.dry_run = true;
    let mut reply = Response::new(0, "Preview");
    reply.snapshot = Some(state.clone());
    reply.data = json!([{
        "kind":"gpu_switch","device":"system","previous":"hybrid","desired":"hybrid",
        "target":"hybrid","policy":"auto","status":"preview","reboot":false
    }]);
    app.receive(request.clone(), reply.clone());
    assert!(ui.get_risky() && ui.get_gpu_warning() && ui.get_confirmable());
    assert!(
        ui.get_plan()
            .entries
            .row_data(0)
            .unwrap()
            .note
            .contains("手动")
    );
    assert_eq!(
        app.pending.borrow().as_ref().unwrap().expected_revision,
        Some(state.revision)
    );
    ui.invoke_answer(false);
    reply.data[0]["target"] = json!("discrete");
    app.receive(request.clone(), reply);
    assert!(!ui.get_confirmable() && app.pending.borrow().is_none());
    ui.invoke_answer(false);
    app.receive(request, Response::new(6, blocked));
    assert!(!ui.get_confirmable() && ui.get_preview().contains("挂起"));
    ui.invoke_answer(false);

    state.capabilities.push(Capability {
        kind: "gpu_pending".into(),
        current: json!("discrete"),
        status: Status::Blocked,
        reboot: true,
        ..Default::default()
    });
    view::render(ui, &state, "gpu", history, 1);
    assert_eq!(ui.get_data().graphics.current, "hybrid");
    assert_eq!(ui.get_data().graphics.pending, "discrete");
    assert_eq!(ui.get_data().graphics.status, "pending_reboot");
    assert_eq!(ui.get_data().graphics.choices.row_count(), 0);
    state.capabilities.last_mut().unwrap().reboot = false;
    view::render(ui, &state, "gpu", history, 1);
    assert_eq!(ui.get_data().graphics.status, "unverified");
    assert_eq!(ui.get_data().graphics.hint, "gpu_verify");
    assert_eq!(ui.get_data().graphics.choices.row_count(), 0);
    check_local_rog(ui, app, state, history);
}

fn check_local_rog(ui: &Flyout, app: &App, mut state: Snapshot, history: &History) {
    use crate::core::Status;

    fixture::local_rog(&mut state);
    ui.set_can_elevate_controls(true);
    view::render(ui, &state, "gpu", history, 1);
    assert!(ui.get_data().graphics.authorize);
    assert_eq!(ui.get_data().graphics.choices.row_count(), 0);
    state.capabilities[0].source = "AsusAtkWmi_WMNB".into();
    state.capabilities[0].status = Status::PermissionDenied;
    view::render(ui, &state, "gpu", history, 1);
    assert!(ui.get_data().graphics.authorize);
    ui.set_can_elevate_controls(false);
    state.capabilities[0].status = Status::Available;
    state.capabilities[0].writable = true;
    view::render(ui, &state, "gpu", history, 1);
    let panel = ui.get_data().graphics;
    assert!(ui.get_local() && ui.get_can_inspect() && !panel.authorize);
    assert_eq!(panel.current, "hybrid");
    assert!(
        panel
            .choices
            .iter()
            .map(|c| c.label)
            .eq(["eco", "hybrid", "discrete", "auto"])
    );

    // Bind this machine before previewing. A reply from a different machine
    // than the one that received the click can never be confirmed.
    let mut observation = Response::new(0, "OK");
    observation.snapshot = Some(state.clone());
    app.receive(Request::new(Action::Status), observation);
    app.flight.set(super::Flight::Poll);
    ui.invoke_submit(panel.choices.row_data(0).unwrap().token);
    let request = app.queued.take().unwrap();
    assert!(request.dry_run && !request.confirmed && session_change(&state, &request.action));
    let mut reply = Response::new(0, "Preview");
    reply.snapshot = Some(state.clone());
    reply.data = json!([{
        "kind":"gpu_switch","device":"system","previous":"hybrid","desired":"eco",
        "target":"eco","policy":"manual","status":"preview","reboot":false
    }]);
    app.receive(request.clone(), reply.clone());
    assert!(ui.get_gpu_warning() && ui.get_confirmable());
    ui.invoke_answer(true);
    let confirm = app.queued.take().unwrap();
    assert!(confirm.confirmed && !confirm.dry_run);
    assert_eq!(confirm.action, request.action);
    assert_eq!(confirm.expected_revision, Some(state.revision));
    app.flight.set(super::Flight::Idle);
    ui.set_activity(Activity::Idle);

    reply.data[0]["target"] = json!("discrete");
    app.receive(request.clone(), reply.clone());
    assert!(!ui.get_confirmable() && app.pending.borrow().is_none());
    ui.invoke_answer(false);
    reply.data[0]["target"] = json!("eco");
    state.simulated = true;
    reply.snapshot = Some(state.clone());
    assert!(!session_change(&state, &request.action));
    assert!(!safety::valid_gpu_preview(&request, &reply));
    view::render(ui, &state, "gpu", history, 1);
    assert_eq!(ui.get_data().graphics.choices.row_count(), 0);

    state.simulated = false;
    state.gpu.clear();
    let cap = &mut state.capabilities[0];
    cap.status = Status::Unavailable;
    cap.condition = "No ASUS GPU interface found. Check ATKACPI and ASUS WMI availability.".into();
    cap.current = json!(null);
    cap.choices.clear();
    cap.readable = false;
    cap.verified = false;
    cap.writable = false;
    view::render(ui, &state, "gpu", history, 1);
    let panel = ui.get_data().graphics;
    assert_eq!(ui.get_page(), "gpu");
    assert_eq!(panel.status, "unavailable");
    assert_eq!(panel.condition, state.capabilities[0].condition.as_str());
    assert_eq!(panel.current, "unknown");
    assert_eq!(panel.choices.row_count(), 0);
    assert!(!panel.authorize && !ui.get_can_inspect());
    assert!(!session_change(&state, &request.action));
    ui.set_can_elevate_controls(true);
    view::render(ui, &state, "gpu", history, 1);
    assert!(ui.get_data().graphics.authorize);
    let cap = &mut state.capabilities[0];
    cap.status = Status::Unverified;
    cap.condition = "Cannot verify the ASUS firmware response. Check GPU status".into();
    cap.current = json!("eco");
    cap.readable = true;
    state.gpu.push(crate::core::Gpu {
        state: "unknown".into(),
        model: "Integrated GPU".into(),
        driver: "1.2.3".into(),
        ..Default::default()
    });
    view::render(ui, &state, "gpu", history, 1);
    let panel = ui.get_data().graphics;
    assert_eq!(panel.current, "eco");
    assert!(panel.authorize);
    assert_eq!(panel.choices.row_count(), 0);
    assert_eq!(ui.get_instruments().row_data(0).unwrap().hint, "1.2.3");
    ui.set_can_elevate_controls(false);
    app.snapshot.take();
}

fn check_rog_tray(ui: &Flyout, app: &App, mut state: Snapshot, history: &History) {
    fixture::add_graphics(&mut state);
    fixture::rog_tray(&mut state, false);
    ui.set_can_elevate_controls(true);
    view::render(ui, &state, "overview", history, 1);
    let shortcuts = ui.get_data().shortcuts;
    assert_eq!(shortcuts.row_count(), 4);
    assert!(
        shortcuts
            .iter()
            .all(|row| row.value == "enable_controls" && row.choices.row_count() == 0)
    );
    view::render(ui, &state, "light", history, 1);
    assert!(ui.get_needs_permission());
    view::render(ui, &state, "gpu", history, 1);
    assert!(!ui.get_needs_permission());

    fixture::rog_compatibility(&mut state);
    ui.set_can_elevate_controls(false);
    view::render(ui, &state, "performance", history, 1);
    assert!(
        ui.get_rows()
            .iter()
            .any(|row| row.name == "windows.power_scheme"
                && row.value == "balanced"
                && row.choices.row_count() == 0)
    );
    view::render(ui, &state, "light", history, 1);
    assert!(!ui.get_needs_permission());
    let light = ui.get_lights().row_data(0).unwrap();
    assert!(!light.known && light.data.value.is_empty());
    assert_eq!(light.data.choices.row_count(), 5);

    let mut ready = Response::new(0, "OK");
    ready.snapshot = Some(state.clone());
    for (kind, count, expected) in [
        ("thermal_profile", 3, json!("silent")),
        ("keyboard_backlight", 4, json!(0)),
        ("rgb_effect", 3, json!("white_breathing")),
        ("rgb_color", 4, json!("#66C8BA")),
    ] {
        app.receive(Request::new(Action::Status), ready.clone());
        view::render(ui, &state, "overview", history, 1);
        assert!(ui.get_data().mode.name.is_empty());
        assert_eq!(
            ui.get_home_visible().row_data(0).unwrap().key,
            "thermal_profile/system"
        );
        let row = ui
            .get_data()
            .shortcuts
            .iter()
            .find(|r| r.name == kind)
            .unwrap();
        assert_eq!(row.choices.row_count(), count);
        assert!(row.value.is_empty());
        if kind == "thermal_profile" {
            assert_eq!(row.status, "compatibility");
        }
        assert!(row.choices.iter().all(|option| !option.selected));
        app.flight.set(Flight::Poll);
        ui.invoke_submit(row.choices.row_data(0).unwrap().token);
        let request = app.queued.take().unwrap();
        assert!(request.dry_run && session_change(&state, &request.action));
        let Action::Set { change } = &request.action else {
            panic!("Expected a laptop change")
        };
        assert_eq!(change.kind, kind);
        assert_eq!(change.value, expected);
        let op = safety::prepare_set(&state, change).unwrap();
        assert!(safety::manual_only(&op));
        let mut preview = ready.clone();
        preview.data = json!([{
            "kind":kind, "device":change.device, "desired":expected, "previous":null,
            "status":"preview", "manual_only":true, "command":true
        }]);
        if kind == "thermal_profile" {
            assert!(review::verify(&request, &preview).is_err());
            preview.data[0]["confirmation"] = json!(safety::ROG_UNCONFIRMED);
            let mut incomplete = preview.clone();
            incomplete.data[0]["command"] = json!(false);
            assert!(review::verify(&request, &incomplete).is_err());
        }
        app.receive(request.clone(), preview);
        assert!(ui.get_confirmable() && !ui.get_risky());
        if kind == "thermal_profile" {
            let notice = ui
                .global::<Words>()
                .invoke_title(safety::ROG_UNCONFIRMED.into());
            assert_ne!(notice, safety::ROG_UNCONFIRMED);
            assert!(
                ui.get_plan()
                    .entries
                    .row_data(0)
                    .unwrap()
                    .note
                    .contains(notice.as_str())
            );
        } else {
            let line = ui.get_plan().entries.row_data(0).unwrap();
            assert!(line.previous.is_empty() && line.note.is_empty());
            assert!(!line.requested.is_empty());
        }
        ui.invoke_answer(true);
        let sent = app.queued.take().unwrap();
        assert_eq!(sent.action, request.action);
        assert!(sent.confirmed && !sent.dry_run);
        assert_eq!(sent.expected_revision, Some(state.revision));
        if kind == "thermal_profile" {
            let mut updated = state.clone();
            assert!(!state::stale(&sent, &state, &updated));
            updated
                .capabilities
                .iter_mut()
                .find(|cap| cap.kind == kind)
                .unwrap()
                .condition
                .clear();
            assert!(state::stale(&sent, &state, &updated));
        } else {
            let mut accepted =
                Response::new(12, "Request accepted. Hardware readback unavailable.");
            accepted.snapshot = Some(state.clone());
            accepted.outcome = Some(crate::core::Outcome::AcceptedWithoutReadback);
            accepted.data = json!([{
                "kind":kind, "device":"keyboard", "desired":expected,
                "command":true, "status":"unverified"
            }]);
            app.receive(sent, accepted);
            assert!(!ui.get_showing_result() && !ui.get_has_preview());
            assert_eq!(ui.get_message(), "command_sent");
            assert_eq!(ui.get_last_change().status, "command_sent");
            app.feedback.stop();
            ui.set_message("".into());
        }
        app.flight.set(Flight::Idle);
        ui.set_activity(Activity::Idle);
    }
    app.snapshot.take();
}

fn check_windows_plans(ui: &Flyout, app: &App, mut state: Snapshot, history: &History) {
    let a = "scheme-0123456789abcdef0123456789abcdef";
    let b = "scheme-fedcba9876543210fedcba9876543210";
    let cap = state
        .capabilities
        .iter_mut()
        .find(|c| c.kind == "performance_profile")
        .unwrap();
    cap.id = "windows.power_scheme".into();
    cap.controller = "Windows Power API".into();
    cap.choices = vec!["balanced".into(), b.into(), a.into()];
    cap.current = json!(a);
    assert!(
        serde_json::to_value(&*cap)
            .unwrap()
            .get("choice_labels")
            .is_none()
    );
    assert_eq!(
        view::control_label(cap, &cap.current),
        "Custom power plan 1"
    );
    cap.choice_labels = [(a.into(), "quiet".into()), (b.into(), "quiet".into())].into();
    assert_eq!(view::plan_label(cap, a).unwrap(), "quiet · 1");
    assert_eq!(view::plan_label(cap, b).unwrap(), "quiet · 2");
    cap.choice_labels.insert(b.into(), b.into());
    assert_eq!(view::control_label(cap, &json!(b)), "Custom power plan 2");
    cap.choice_labels.insert(b.into(), "Studio".into());
    view::render(ui, &state, "all", history, 1);
    ui.set_tool_query("Studio".into());
    let hit = ui.get_results().row_data(0).unwrap();
    assert_eq!(hit.kind, "performance_profile");
    assert_eq!(hit.detail, "quiet");
    assert!(!hit.terms.contains("scheme-"));
    ui.set_tool_query(Default::default());
    view::render(ui, &state, "performance", history, 1);
    let mode = ui.get_data().mode;
    assert!(mode.literal_value && mode.value == "quiet" && !mode.has_preset);
    let plan = ui
        .get_rows()
        .iter()
        .find(|r| r.name == "windows.power_scheme")
        .unwrap();
    assert!(plan.literal_value && plan.value == "quiet");
    let option = plan.choices.iter().find(|c| c.label == "Studio").unwrap();
    assert!(option.literal && !option.selected);
    let action: Action = serde_json::from_str(&option.token).unwrap();
    assert!(matches!(&action, Action::Set { change } if change.value == b));
    let mut response = Response::new(0, "OK");
    response.snapshot = Some(state.clone());
    response.data = json!([{"kind":"performance_profile","device":"system",
        "previous":a,"desired":b,"actual":b,"status":"verified"}]);
    let preview = plan::build(ui, None, &response)
        .entries
        .row_data(0)
        .unwrap();
    assert_eq!(preview.previous, "quiet");
    assert_eq!(preview.requested, "Studio");
    let line = receipt::report(&action, &response)
        .entries
        .row_data(0)
        .unwrap();
    assert!(line.previous_literal && line.requested_literal && line.reported_literal);
    assert_eq!(line.previous, "quiet");
    assert_eq!(line.requested, "Studio");
    assert_eq!(line.reported, "Studio");
    assert_eq!(
        receipt::report(&action, &Response::new(5, "Offline"))
            .entries
            .row_data(0)
            .unwrap()
            .requested,
        "custom_plan"
    );

    let draft = profiles::Draft::open(ui, &state, None).unwrap();
    let title = ui
        .global::<Words>()
        .invoke_title("windows.power_scheme".into());
    assert!(
        ui.get_profile_fields()
            .iter()
            .any(|f| f.label == title && f.choices.iter().any(|v| v == "quiet"))
    );
    let profile = draft.compose("Work").unwrap();
    assert_eq!(profile.performance.as_ref().unwrap().mode, a);
    let preview = profiles::preview(ui, &profile, &response);
    assert!(preview.contains("quiet") && !preview.contains("scheme-"));
    response.data = json!({
        "command":"create_rule",
        "rule":{"name":"Travel","event":"ac_connected","profile":"Work"},
        "changes":[
            {"kind":"performance_profile","device":"system","value":a},
            {"kind":"display_refresh_rate","device":"internal","value":120},
            {"kind":"fan_curve","device":"cpu-fan","value":"balanced"}
        ]
    });
    let rule = editor::rule_preview(&response, ui).unwrap();
    assert!(rule.contains(&format!("{title} → quiet")));
    assert!(rule.contains("→ 120 Hz") && rule.ends_with("→ balanced"));
    assert!(!rule.contains("scheme-"));
    app.dismiss();
}

#[test]
fn renders_and_navigates_one_localized_tray_panel() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(Cell::new(Some(window.clone()))))).unwrap();
    let ui = view::new_flyout().unwrap();
    ui.show().unwrap();
    super::share::check_export_state(&ui);
    let (mut snap, history) = fixture::sample().unwrap();
    ui.set_tray(true);
    let localized = fixture::PREVIEWS.map(|(name, theme)| (name, "zh", theme));
    for (name, language, theme) in std::iter::once(("overview", "en", "dark")).chain(localized) {
        slint::select_bundled_translation(language).unwrap();
        assert_eq!(ui.get_system_language(), language);
        ui.set_theme(theme.into());
        ui.set_language(language.into());
        view::render(&ui, &snap, name, &history, 1);
        let pixels = draw_panel(&ui, &window);
        assert_eq!(ui.get_page(), name);
        if name == "overview" {
            assert_eq!(ui.get_instruments().row_count(), 0);
            let mode = ui.get_data().mode;
            assert!(mode.has_preset);
            assert_eq!(mode.value, "balanced");
            let brand = if theme == "dark" {
                Rgb8Pixel::new(0xE6, 0xC5, 0x8E)
            } else {
                Rgb8Pixel::new(0x80, 0x5B, 0x22)
            };
            let (rows, _) = pixels.as_chunks::<360>();
            let mut footer = rows.iter().rev().take(54);
            assert!(
                footer.any(|row| row[..48].contains(&brand)),
                "{theme} tray icon"
            );
        }
        if name == "monitoring" {
            let usage = ui.get_instruments();
            assert_eq!(usage.row_count(), 3);
            assert_eq!(usage.row_data(0).unwrap().value, "12.5%");
            assert_eq!(usage.row_data(1).unwrap().value, "8%");
            assert_eq!(usage.row_data(2).unwrap().value, "37.5%");
            let graph = ui.get_graph();
            assert_eq!(graph.primary_value, "46.5°C");
            assert_eq!(graph.secondary_value, "42°C");
            let readings = ui.get_readings();
            assert_eq!(readings.row_data(0).unwrap().selected, 1);
            assert_eq!(readings.row_data(1).unwrap().selected, 2);
            ui.set_expanded(true);
            draw_panel(&ui, &window);
            ui.set_expanded(false);
        }
    }
    ui.set_tray(false);
    slint::select_bundled_translation("zh").unwrap();
    let runtime = Builder::new_current_thread().build().unwrap();
    let app = App::new(&ui, runtime.handle().clone(), Settings::default());
    for (selection, locale) in [
        ("zh", "zh"),
        ("en", "en"),
        ("system", crate::i18n::system_language()),
        ("zh", "zh"),
    ] {
        app.config.borrow_mut().ui.language = selection.into();
        app.preferences().unwrap();
        assert_eq!(ui.get_language(), selection);
        assert_eq!(ui.get_system_language(), locale);
        let title = |key: &str| ui.global::<Words>().invoke_title(key.into());
        let (settings, sensor) = if locale == "zh" {
            ("设置", "BAT0 温度")
        } else {
            ("Settings", "BAT0 temperature")
        };
        assert_eq!(title("settings"), settings);
        assert_eq!(title("BAT0 temperature"), sensor);
        assert_eq!(title("ROG STRIX B650E-F"), "ROG STRIX B650E-F");
    }
    bind(&ui, &app);
    // Custom names that coincide with translation keys must stay recognizable.
    let mut named = snap.clone();
    named.profiles = vec!["quiet".into(), "balanced".into()];
    named.profile = Some("quiet".into());
    named.automation.rules = vec!["active".into()];
    view::render(&ui, &named, "profiles", &history, 1);
    let profiles = ui.get_profile_page().items;
    let current = profiles.row_data(0).unwrap();
    assert!(current.active && current.custom && current.apply.is_empty());
    assert_eq!(current.title, "quiet");
    let preset = profiles.row_data(1).unwrap();
    assert!(!preset.custom && !preset.apply.is_empty());
    assert_eq!(
        preset.title,
        ui.global::<Words>().invoke_title("balanced".into())
    );
    for (page, key, value) in [
        ("diagnostics", "profile", "quiet"),
        ("automation", "rules", "active"),
    ] {
        view::render(&ui, &named, page, &history, 1);
        assert!(
            ui.get_rows()
                .iter()
                .any(|r| r.name == key && r.value == value && r.literal_value)
        );
    }
    if graviola::util::is_cpu_supported() {
        assert_eq!(ui.get_update_state(), "idle");
    } else {
        assert_eq!(ui.get_update_state(), "manual");
        ui.invoke_update_action("check".into());
        assert_eq!(ui.get_update_state(), "manual");
    }
    check_overview_mode(&ui, &app, snap.clone(), &history);
    check_graphics(&ui, &app, snap.clone(), &history);
    check_rog_tray(&ui, &app, snap.clone(), &history);
    let mut flow = snap.clone();
    fixture::flow_power(&mut flow);
    view::render(&ui, &flow, "performance", &history, 1);
    draw_panel(&ui, &window);
    let rows = ui.get_rows();
    let thermal = rows
        .iter()
        .find(|row| row.name == "thermal_profile")
        .unwrap();
    assert_eq!(thermal.choices.row_count(), 3);
    assert!(thermal.choices.iter().all(|c| !c.selected));
    let power = rows.iter().find(|row| row.name == "ppt_pl1_spl").unwrap();
    assert!(power.detail.contains("15–55 W"));
    let action: Action = serde_json::from_str(&power.choices.row_data(0).unwrap().token).unwrap();
    assert!(session_change(&flow, &action));
    flow.desktop_controls = false;
    assert!(!session_change(&flow, &action));
    view::render(&ui, &flow, "performance", &history, 1);
    assert!(ui.get_rows().iter().all(|row| row.choices.row_count() == 0));
    let mut desktop = snap.clone();
    fixture::strix(&mut desktop);
    desktop.simulated = false;
    view::render(&ui, &desktop, "cooling", &history, 1);
    draw_panel(&ui, &window);
    for name in ["cpu-fan", "aio-pump", "chassis-fan-1"] {
        let row = ui.get_rows().iter().find(|r| r.name == name).unwrap();
        let caption = ui.global::<Words>().invoke_title(name.into());
        assert!(
            ui.get_instruments()
                .iter()
                .any(|v| v.title == caption && v.unit == "RPM" && v.hint.contains("PWM"))
        );
        assert_eq!(row.choices.row_count(), 1);
    }
    desktop.service = "local".into();
    view::render(&ui, &desktop, "light", &history, 1);
    draw_panel(&ui, &window);
    assert!(
        ui.get_rows()
            .iter()
            .any(|r| r.name == "rgb_effect" && r.choices.row_count() > 1)
    );
    let lighting = ui.get_lights().row_data(0).unwrap();
    assert!(!lighting.known && lighting.data.value.is_empty());
    assert_eq!(lighting.data.choices.row_count(), 5);
    assert!(lighting.data.choices.iter().all(|choice| !choice.selected));
    let mut thinkpad = snap.clone();
    fixture::thinkpad(&mut thinkpad);
    view::render(&ui, &thinkpad, "battery", &history, 1);
    draw_panel(&ui, &window);
    let pack = ui.get_packs().row_data(0).unwrap();
    assert!(pack.percent == 72. && pack.health == "95%" && pack.cycles == "124");
    assert_eq!(ui.get_lights().row_count(), 0);
    view::render(&ui, &thinkpad, "gpu", &history, 1);
    let panel = ui.get_data().graphics;
    assert!(panel.thinkpad);
    assert_eq!(panel.hint, "thinkpad_gpu");
    assert_eq!(panel.choices.row_count(), 2);
    for (page, kind) in [
        ("battery", "battery_pause"),
        ("battery", "battery_full"),
        ("display", "display_privacy_guard"),
        ("firmware", "FnLock"),
        ("firmware", "CPUPowerManagement"),
        ("firmware", "StartupOptionKeys"),
        ("firmware", "KeyboardBeep"),
    ] {
        view::render(&ui, &thinkpad, page, &history, 1);
        assert!(
            ui.get_rows().iter().any(|r| r.name == kind
                && r.choices.row_count() == if page == "battery" { 1 } else { 2 }),
            "{kind}"
        );
    }
    for mut laptop in [snap.clone(), thinkpad.clone()] {
        fixture::laptop_controls(&mut laptop);
        view::render(&ui, &laptop, "display", &history, 1);
        let brightness = ui
            .get_rows()
            .iter()
            .find(|r| r.name == "display_brightness")
            .unwrap();
        assert_eq!(brightness.value, "75%");
        assert_eq!(brightness.choices.row_count(), 5);
        if laptop.device.vendor == "ASUS" {
            view::render(&ui, &laptop, "board", &history, 1);
            assert!(
                ui.get_rows()
                    .iter()
                    .any(|r| r.name == "boot_sound" && r.choices.row_count() == 2)
            );
        }
        laptop.service = "local".into();
        view::render(&ui, &laptop, "display", &history, 1);
        assert!(
            ui.get_rows()
                .iter()
                .any(|r| r.name == "display_refresh_rate" && r.choices.row_count() == 3)
        );
        assert!(
            ui.get_rows()
                .iter()
                .any(|r| r.name == "display_brightness" && r.choices.row_count() == 0)
        );
    }
    check_windows_plans(&ui, &app, snap.clone(), &history);

    thinkpad.simulated = false;
    thinkpad.service = "local".into();
    thinkpad.capabilities.push(crate::core::Capability {
        id: "kwin.trackpoint_scroll".into(),
        kind: "trackpoint_scroll".into(),
        device: "trackpoint".into(),
        source: "org.kde.KWin.InputDevice".into(),
        controller: "KWin".into(),
        current: json!(true),
        readable: true,
        verified: true,
        writable: true,
        status: crate::core::Status::Available,
        ..Default::default()
    });
    view::render(&ui, &thinkpad, "input", &history, 1);
    let interactive: Vec<_> = ui
        .get_rows()
        .iter()
        .filter(|r| r.choices.row_count() > 0)
        .collect();
    assert_eq!(interactive.len(), 1);
    assert_eq!(interactive[0].name, "trackpoint_scroll");

    view::render(&ui, &snap, "overview", &history, 1);
    let mut curve = Response::new(0, "OK");
    curve.snapshot = Some(snap.clone());
    app.receive(Request::new(Action::Status), curve.clone());
    let preset = crate::core::cooling::Curve::preset("airflow").unwrap();
    curve.data = toml::to_string(&preset).unwrap().into();
    app.receive(
        Request::new(Action::CurveShow {
            name: "airflow".into(),
        }),
        curve,
    );
    assert!(!ui.get_confirmable());
    assert_eq!(ui.get_points().row_count(), preset.points.len());
    draw_panel(&ui, &window);
    ui.invoke_answer(false);
    assert!(app.pending.borrow().is_none());
    ui.invoke_navigate("cooling".into());
    assert!(ui.get_rows().iter().all(|r| r.choices.row_count() == 0));
    ui.invoke_navigate("performance".into());
    assert!(ui.get_rows().iter().any(|r| r.choices.row_count() == 5));
    let mut request = Request::new(Action::ProfileApply {
        name: "gaming".into(),
    });
    request.dry_run = true;
    let mut response = Response::new(0, "Preview");
    let mut with_gpu = snap.clone();
    fixture::add_graphics(&mut with_gpu);
    response.snapshot = Some(with_gpu);
    response.data = json!([{"kind":"gpu_switch","device":"system","previous":"hybrid","desired":"eco",
        "target":"eco","policy":"manual","status":"preview","reboot":false}]);
    app.receive(request, response);
    assert!(app.pending.borrow().is_some());
    assert!(ui.get_risky());
    assert!(ui.get_confirmable());
    app.flight.set(super::Flight::Poll);
    ui.invoke_answer(true);
    let queued = app.queued.borrow();
    let confirm = queued.as_ref().unwrap();
    assert!(confirm.confirmed && !confirm.dry_run);
    assert_eq!(confirm.expected_revision, Some(42));
    drop(queued);

    // Losing the service must discard the queued write even for an identical
    // machine identity. Local telemetry remains available without any controls.
    snap.service = "local".into();
    let mut local = Response::new(0, "OK");
    local.snapshot = Some(snap);
    app.receive(Request::new(Action::Status), local);
    assert!(app.queued.borrow().is_none());
    assert!(ui.get_online() && ui.get_local());
    assert_eq!(
        ui.global::<Words>().invoke_title("local".into()),
        "本地模式"
    );
    assert!(ui.get_rows().iter().all(|r| r.choices.row_count() == 0));
    assert!(
        !ui.get_pages()
            .iter()
            .any(|p| p == "automation" || p == "profiles")
    );
    // Elevating the desktop client grants specific laptop commands. Policy
    // and test alerts still require the service.
    let mut desktop = app.snapshot.borrow().as_ref().unwrap().clone();
    desktop.simulated = false;
    desktop.desktop_controls = true;
    desktop.alerts.push("Check the power adapter".into());
    view::render(&ui, &desktop, "alerts", &history, 1);
    assert!(ui.get_rows().iter().all(|r| r.choices.row_count() == 0));
    app.snapshot.replace(Some(desktop));
    ui.invoke_submit(serde_json::to_string(&Action::AlertTest).unwrap().into());
    assert!(app.queued.borrow().is_none());
    draw_panel(&ui, &window);

    app.receive(Request::new(Action::Status), Response::new(5, "Offline"));
    assert!(app.snapshot.borrow().is_none());
    assert!(app.queued.borrow().is_none());
    assert!(!ui.get_online());
    assert_eq!(ui.get_rows().row_count(), 0);
    assert_eq!(ui.get_instruments().row_count(), 0);
    quick_tests::check(&ui, &app);
}
