//! Exercise shortcuts and page navigation on the same software window.
use super::{App, Flyout, fixture, view};
use crate::core::{Action, Capability, Request, Response, Snapshot, Status, safety};
use serde_json::json;
use slint::{ComponentHandle, Model};
use std::rc::Rc;

fn check_targets(ui: &Flyout, state: &Snapshot) {
    let data = ui.get_data();
    for entry in std::iter::once(data.mode).chain(data.shortcuts.iter()) {
        for option in entry.choices.iter() {
            let Action::Set { change } = serde_json::from_str(&option.token).unwrap() else {
                panic!("Expected a previewable setting")
            };
            assert!(!change.value.is_null());
            assert_eq!(change.kind, entry.name.as_str());
            assert_eq!(change.device.as_deref(), Some(entry.detail.as_str()));
            safety::prepare(state, &change).unwrap();
        }
    }
}

pub(super) fn check(ui: &Flyout, app: &Rc<App>) {
    let (mut laptop, mut history) = fixture::sample().unwrap();
    fixture::quick_panel(&mut laptop, &mut history, false);
    interactions(ui, app, laptop.clone());
    view::render_flyout(ui, &laptop);
    let original = ui.get_data();
    assert!(ui.get_simulated() && ui.get_can_inspect() && ui.get_online());
    assert!(original.ac && original.battery == "72%");
    assert_eq!(original.device, "Zephyrus M16");
    for (index, (title, value, unit)) in [
        ("CPU", "48", "°C"),
        ("GPU", "42", "°C"),
        ("fan", "2100", "RPM"),
    ]
    .into_iter()
    .enumerate()
    {
        let metric = original.metrics.row_data(index).unwrap();
        assert_eq!(metric.title, title);
        assert_eq!(metric.value, value);
        assert_eq!(metric.unit, unit);
        assert_eq!(metric.warmth, 0.);
    }
    assert_eq!(original.mode.choices.row_count(), 3);
    assert!(original.mode.choices.row_data(1).unwrap().selected);
    assert_eq!(original.graphics.current, "hybrid");
    assert_eq!(original.graphics.choices.row_count(), 4);
    assert_eq!(original.usage.row_count(), 0);
    assert_eq!(original.shortcuts.row_count(), 4);
    let brightness = original.shortcuts.row_data(1).unwrap();
    assert_eq!(brightness.level, 74);
    assert_eq!(brightness.choices.row_data(0).unwrap().label, "1%");
    assert_eq!(brightness.choices.row_data(99).unwrap().label, "100%");
    for (i, (page, value, count)) in [
        ("display", "240 Hz", 3),
        ("display", "75%", 100),
        ("battery", "80%", 3),
        ("light", "2", 4),
    ]
    .into_iter()
    .enumerate()
    {
        let entry = original.shortcuts.row_data(i).unwrap();
        assert_eq!(entry.selector, page);
        assert_eq!(entry.value, value);
        assert_eq!(entry.choices.row_count(), count);
        assert!(entry.has_preset);
    }
    check_targets(ui, &laptop);

    // Telemetry updates must not recreate button repeaters or show stale data.
    laptop.cpu.temperature_celsius = None;
    laptop.gpu[0].state = "suspended".into();
    laptop.sensors.last_mut().unwrap().status = "cached".into();
    view::render_flyout(ui, &laptop);
    let next = ui.get_data();
    assert!(original.metrics == next.metrics);
    assert!(original.mode.choices == next.mode.choices);
    assert!(original.graphics.choices == next.graphics.choices);
    assert!(original.shortcuts == next.shortcuts);
    assert!(brightness.choices == next.shortcuts.row_data(1).unwrap().choices);
    assert!(
        next.metrics
            .iter()
            .all(|m| m.value == "—" && m.unit.is_empty())
    );

    // Only the active GPU supplies the compact status line.
    laptop.cpu.temperature_celsius = Some(85.);
    laptop.gpu[1].temperature_celsius = Some(42.);
    view::render_flyout(ui, &laptop);
    let hot = ui.get_data().metrics;
    assert_eq!(hot.row_data(0).unwrap().warmth, 0.5);
    assert_eq!(hot.row_data(1).unwrap().value, "42");
    laptop.cpu.temperature_celsius = Some(48.);
    laptop.sensors[0].status = "cached".into();
    view::render_flyout(ui, &laptop);
    let cached = ui.get_data().metrics.row_data(0).unwrap();
    assert_eq!(cached.value, "—");
    brightness_levels(ui, &laptop);
    let mut many_rates = laptop.clone();
    let display = many_rates
        .capabilities
        .iter_mut()
        .find(|c| c.kind == "display_refresh_rate")
        .unwrap();
    display.choices = ["90", "120", "60", "165", "144", "240"]
        .map(String::from)
        .into();
    display.current = json!(165);
    view::render_flyout(ui, &many_rates);
    let rates = ui.get_data().shortcuts.row_data(0).unwrap().choices;
    assert!(
        rates
            .iter()
            .map(|c| c.label)
            .eq(["60 Hz", "165 Hz", "240 Hz"])
    );
    assert!(rates.row_data(1).unwrap().selected);

    laptop.simulated = false;
    laptop.service = "local".into();
    view::render_flyout(ui, &laptop);
    let local = ui.get_data();
    assert!(ui.get_local() && !ui.get_simulated() && !ui.get_can_inspect());
    assert_eq!(local.mode.status, "read_only");
    assert_eq!(local.mode.choices.row_count(), 0);
    assert_eq!(local.graphics.choices.row_count(), 0);
    for entry in local.shortcuts.iter() {
        let expected = if entry.name == "display_refresh_rate" {
            3
        } else {
            0
        };
        assert_eq!(entry.choices.row_count(), expected);
    }
    laptop.service = "degraded".into();
    laptop.alerts.push("Check the display route".into());
    laptop.capabilities.push(Capability {
        kind: "gpu_pending".into(),
        current: json!("discrete"),
        status: Status::Blocked,
        reboot: true,
        ..Default::default()
    });
    view::render_flyout(ui, &laptop);
    let blocked = ui.get_data();
    assert!(ui.get_degraded() && !ui.get_local());
    assert_eq!(blocked.alerts, 1);
    assert_eq!(blocked.graphics.status, "pending_reboot");
    assert_eq!(blocked.graphics.pending, "discrete");
    assert_eq!(blocked.graphics.choices.row_count(), 0);
    alternatives(ui);
}

fn navigation(panel: &Flyout, app: &App, ready: &Response) {
    assert!(panel.window().is_visible() && panel.get_online());
    panel.invoke_navigate("overview".into());
    assert_eq!(panel.get_page(), "overview");
    let height = panel.get_panel_height();
    assert_eq!(height, 498.);
    assert!(!panel.get_pinned() && !panel.get_expanded());

    // Navigating in the directory preserves the return path across polls.
    panel.invoke_navigate("all".into());
    assert_eq!(panel.get_page(), "all");
    assert_eq!(panel.get_panel_height(), height);
    let sections = panel.get_sections();
    assert_eq!(sections.row_count(), 4);
    panel.set_expanded(true);
    assert_eq!(panel.get_panel_height(), 594.);
    assert!(panel.get_pages().iter().any(|p| p == "monitoring"));
    panel.invoke_navigate("monitoring".into());
    panel.invoke_range(15);
    assert_eq!(panel.get_minutes(), 15);
    app.receive(Request::new(Action::Status), ready.clone());
    assert_eq!(panel.get_sections(), sections);
    assert_eq!(panel.get_page(), "monitoring");
    panel.invoke_back();
    assert_eq!(panel.get_page(), "all");
    assert!(panel.get_expanded());
    panel.invoke_back();
    assert_eq!(panel.get_page(), "overview");
    assert!(!panel.get_expanded());

    // A nested editor has its own back step and refuses invalid input.
    panel.invoke_navigate("profiles".into());
    let import = panel
        .get_rows()
        .iter()
        .find_map(|r| r.choices.iter().find(|c| c.label == "import"))
        .unwrap();
    panel.invoke_submit(import.token);
    assert_eq!(panel.get_editor(), "import");
    assert_eq!(panel.get_panel_height(), height);
    panel.invoke_finish_edit("[invalid".into());
    assert!(!panel.get_validation_error().is_empty() && app.queued.borrow().is_none());
    panel.invoke_back();
    assert!(panel.get_editor().is_empty() && panel.get_validation_error().is_empty());
    assert_eq!(panel.get_page(), "profiles");
    panel.invoke_back();
    assert_eq!(panel.get_page(), "overview");
}

fn interactions(panel: &Flyout, app: &Rc<App>, state: Snapshot) {
    // Hold the queue behind a synthetic poll so no callback can start real IPC.
    app.active.set(true);
    let revision = state.revision;
    let mut ready = Response::new(0, "OK");
    ready.snapshot = Some(state);
    app.receive(Request::new(Action::Status), ready.clone());
    navigation(panel, app, &ready);

    // Polls must neither report a successful action nor immediately erase one.
    assert!(panel.get_message().is_empty());
    app.receive(Request::new(Action::Probe), ready.clone());
    assert_eq!(panel.get_message(), "OK");
    app.receive(Request::new(Action::Status), ready.clone());
    assert_eq!(panel.get_message(), "OK");

    // Opening GPU controls directly and refreshing never look up processes.
    panel.invoke_navigate("gpu".into());
    assert_eq!(panel.get_page(), "gpu");
    app.receive(Request::new(Action::Status), ready.clone());
    assert!(panel.get_can_inspect() && app.queued.borrow().is_none());
    panel.invoke_processes();
    let query = app.queued.take().unwrap();
    assert_eq!(query, Request::new(Action::GpuProcesses));
    let mut processes = Response::new(0, "OK");
    processes.data = json!([{"pid":123,"device":"gpu","name":"example"}]);
    app.receive(query, processes);
    assert!(panel.get_preview().contains("example") && panel.get_preview().contains("123"));
    assert!(!panel.get_confirmable() && app.pending.borrow().is_none());
    assert!(panel.get_message().is_empty());
    assert_eq!(panel.get_panel_height(), 498.);
    panel.invoke_back();
    assert!(panel.get_preview().is_empty());
    assert_eq!(panel.get_page(), "gpu");
    panel.invoke_back();
    assert_eq!(panel.get_page(), "overview");
    panel.invoke_navigate("gpu".into());
    panel.set_pinned(true);
    panel.set_expanded(true);
    assert_eq!(panel.get_panel_width().round() as u32, 520);
    assert!(panel.get_pinned() && panel.get_expanded());

    let choices = panel.get_data().graphics.choices;
    let eco = choices.iter().find(|c| c.label == "eco").unwrap();
    let mut preview = ready.clone();
    preview.data = json!([{
        "kind":"gpu_switch","device":"system","previous":"hybrid","desired":"eco",
        "target":"eco","policy":"manual","status":"preview","reboot":false
    }]);
    let submit = || {
        panel.invoke_submit(eco.token.clone());
        assert!(panel.get_busy());
        let request = app.queued.take().unwrap();
        assert!(request.dry_run && !request.confirmed);
        request
    };

    // Closing cancels queued work, delayed replies and an open review.
    panel.invoke_submit(eco.token.clone());
    assert!(app.queued.borrow().is_some());
    app.hide_panel();
    assert!(!panel.window().is_visible() && app.queued.borrow().is_none());
    app.show_panel(false).unwrap();
    assert_eq!(panel.get_page(), "overview");
    assert!(!panel.get_pinned() && !panel.get_expanded());
    assert_eq!(panel.get_panel_width().round() as u32, 360);
    panel.invoke_navigate("gpu".into());
    let epoch = app.panel_epoch.get();
    let delayed = submit();
    app.hide_panel();
    app.receive_for_epoch(epoch, delayed, preview.clone());
    app.show_panel(false).unwrap();
    assert!(panel.window().is_visible() && panel.get_preview().is_empty());
    assert!(!app.dialog.get() && app.pending.borrow().is_none());
    panel.invoke_navigate("gpu".into());
    app.receive(submit(), preview.clone());
    assert!(panel.get_confirmable() && panel.get_gpu_warning() && panel.get_risky());
    assert_eq!(panel.get_panel_height(), 498.);
    panel.set_available_height(387.);
    assert_eq!(panel.get_panel_height(), 387.);
    panel.set_available_height(642.);
    assert!(!panel.get_preview().is_empty() && app.queued.borrow().is_none());
    app.hide_panel();
    assert!(app.pending.borrow().is_none() && panel.get_preview().is_empty());

    // A confirmed write still needs its result even if the popup closes.
    app.show_panel(false).unwrap();
    panel.invoke_navigate("gpu".into());
    let epoch = app.panel_epoch.get();
    let request = submit();
    app.receive(request.clone(), preview);
    panel.invoke_answer(true);
    app.hide_panel();
    let write = app.queued.take().unwrap();
    assert_eq!(write.action, request.action);
    assert!(write.confirmed && !write.dry_run);
    assert_eq!(write.expected_revision, Some(revision));
    ready.snapshot.as_mut().unwrap().revision += 1;
    app.receive_for_epoch(epoch, write, ready);
    assert!(panel.get_message().is_empty());
    assert_eq!(
        app.snapshot.borrow().as_ref().unwrap().revision,
        revision + 1
    );

    app.show_panel(false).unwrap();
    app.receive(Request::new(Action::Status), Response::new(5, "Offline"));
    assert!(!panel.get_online() && !panel.get_can_inspect());
    assert_eq!(panel.get_data().shortcuts.row_count(), 0);
    panel.invoke_processes();
    assert!(app.queued.borrow().is_none());
    app.hide_panel();
}

fn brightness_levels(ui: &Flyout, laptop: &Snapshot) {
    let mut state = laptop.clone();
    let index = state
        .capabilities
        .iter()
        .position(|c| c.kind == "display_brightness")
        .unwrap();
    let brightness = &mut state.capabilities[index];
    brightness.choices = ["88", "20", "41", "20", "0", "101", "bad"]
        .map(String::from)
        .into();
    brightness.current = json!(37);
    view::render_flyout(ui, &state);
    let row = ui.get_data().shortcuts.row_data(1).unwrap();
    assert_eq!(row.value, "37%");
    assert!(!row.has_preset);
    assert_eq!(row.level, 1);
    assert!(
        row.choices
            .iter()
            .map(|c| c.label)
            .eq(["20%", "41%", "88%"])
    );
    check_targets(ui, &state);
    state.capabilities[index].current = json!(88);
    view::render_flyout(ui, &state);
    let updated = ui.get_data().shortcuts.row_data(1).unwrap();
    assert!(row.choices == updated.choices);
    assert!(updated.has_preset && updated.choices.row_data(2).unwrap().selected);
    assert_eq!(updated.level, 2);
    state.capabilities[index].verified = false;
    view::render_flyout(ui, &state);
    let disabled = ui.get_data().shortcuts.row_data(1).unwrap();
    assert_eq!(disabled.choices.row_count(), 0);

    let count = ui.get_data().shortcuts.row_count();
    let current = state.capabilities[index].clone();
    let panel = &mut state.capabilities[index];
    panel.status = Status::Unavailable;
    panel.current = json!(null);
    panel.choices.clear();
    panel.writable = false;
    panel.readable = false;
    view::render_flyout(ui, &state);
    let shortcuts = ui.get_data().shortcuts;
    assert_eq!(shortcuts.row_count(), count);
    let missing = shortcuts.row_data(1).unwrap();
    assert_eq!(missing.name, "display_brightness");
    assert_eq!(missing.status, "unavailable");
    assert_eq!(missing.choices.row_count(), 0);
    state.capabilities[index] = current;
    state.capabilities[index].verified = true;
    view::render_flyout(ui, &state);
    let recovered = ui.get_data().shortcuts.row_data(1).unwrap();
    assert_eq!(recovered.value, "88%");
    assert_eq!(recovered.choices.row_count(), 3);
}

fn alternatives(ui: &Flyout) {
    let (mut state, _) = fixture::sample().unwrap();
    state.capabilities.clear();
    state.capabilities.push(Capability {
        kind: "gpu_switch".into(),
        status: Status::Unsupported,
        ..Default::default()
    });
    view::render_flyout(ui, &state);
    assert!(ui.get_data().graphics.status.is_empty());
    let usage = ui.get_data().usage;
    assert_eq!(usage.row_count(), 3);
    assert_eq!(usage.row_data(2).unwrap().percent, 37.5);
    fixture::thinkpad(&mut state);
    view::render_flyout(ui, &state);
    let data = ui.get_data();
    assert_eq!(data.usage.row_count(), 0);
    assert_eq!(data.shortcuts.row_count(), 2);
    let privacy = data.shortcuts.row_data(1).unwrap();
    assert_eq!(privacy.name, "display_privacy_guard");
    assert_eq!(privacy.choices.row_count(), 2);
    assert_eq!(
        data.shortcuts.row_data(0).unwrap().name,
        "battery_charge_threshold"
    );
    // The second pack only exposes a start/end pair.
    let mut pack = state.batteries[0].clone();
    pack.id = "BAT1".into();
    state.batteries.push(pack);
    let mut pair = state
        .capabilities
        .iter()
        .find(|c| c.kind == "battery_charge_threshold")
        .unwrap()
        .clone();
    pair.device = "BAT1".into();
    pair.id.push_str(".BAT1");
    state.capabilities.push(pair);
    view::render_flyout(ui, &state);
    let panel = ui.get_data();
    assert!(panel.graphics.thinkpad);
    assert!(panel.mode.name.is_empty());
    let charge = panel.shortcuts.iter().find(|r| r.detail == "BAT1").unwrap();
    assert_eq!(charge.name, "battery_charge_threshold");
    assert_eq!(charge.value, "40 – 80%");
    assert_eq!(charge.choices.row_count(), 3);
    check_targets(ui, &state);

    // A blocked pair must not suppress a verified limit on the same pack.
    state
        .capabilities
        .iter_mut()
        .find(|c| c.kind == "battery_charge_threshold")
        .unwrap()
        .status = Status::ReadOnly;
    view::render_flyout(ui, &state);
    let shortcuts = ui.get_data().shortcuts;
    assert_eq!(shortcuts.row_count(), 3);
    assert_eq!(shortcuts.row_data(0).unwrap().name, "battery_charge_limit");
    assert_eq!(shortcuts.row_data(1).unwrap().detail, "BAT1");

    fixture::strix(&mut state);
    state.simulated = false;
    view::render_flyout(ui, &state);
    let headers = ui.get_data().shortcuts;
    for (i, (device, rpm)) in [
        ("cpu-fan", "1250 RPM"),
        ("chassis-fan-1", "940 RPM"),
        ("aio-pump", "2210 RPM"),
    ]
    .into_iter()
    .enumerate()
    {
        let row = headers.row_data(i).unwrap();
        assert_eq!(row.detail, device);
        assert_eq!(row.reading, rpm);
        assert_eq!(row.choices.row_count(), 1);
    }
    assert_eq!(headers.row_data(3).unwrap().name, "rgb_effect");
    assert_eq!(headers.row_data(4).unwrap().name, "rgb_color");
    check_targets(ui, &state);
    state
        .sensors
        .iter_mut()
        .find(|v| v.device == "cpu-fan")
        .unwrap()
        .status = "cached".into();
    state.service = "local".into();
    view::render_flyout(ui, &state);
    let board = ui.get_data();
    assert!(board.battery.is_empty());
    assert!(board.shortcuts.row_data(0).unwrap().reading.is_empty());
    assert_eq!(board.device, "ROG STRIX B550-I");
    assert_eq!(board.graphics.choices.row_count(), 0);
    assert!(
        board
            .shortcuts
            .iter()
            .any(|r| r.name == "rgb_effect" && r.choices.row_count() == 4)
    );
    assert!(
        board
            .shortcuts
            .iter()
            .any(|r| r.detail == "aio-pump" && r.status == "read_only")
    );
    check_targets(ui, &state);
}
