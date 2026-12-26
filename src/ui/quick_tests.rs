//! Exercise shortcuts and page navigation on the same software window.
use super::{App, EditFields, Flyout, fixture, view};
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
    assert_eq!(brightness.level, 74.);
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
    assert_eq!(next.metrics.row_count(), 0);
    assert!(original.mode.choices == next.mode.choices);
    assert!(original.graphics.choices == next.graphics.choices);
    assert!(original.shortcuts == next.shortcuts);
    assert!(brightness.choices == next.shortcuts.row_data(1).unwrap().choices);

    // Only the active GPU supplies the compact status line.
    laptop.cpu.temperature_celsius = Some(85.);
    laptop.gpu[1].temperature_celsius = Some(42.);
    view::render_flyout(ui, &laptop);
    let hot = ui.get_data().metrics;
    assert_eq!(hot.row_count(), 2);
    assert_eq!(hot.row_data(0).unwrap().warmth, 0.5);
    assert_eq!(hot.row_data(1).unwrap().value, "42");
    laptop.cpu.temperature_celsius = Some(48.);
    laptop.sensors[0].status = "cached".into();
    view::render_flyout(ui, &laptop);
    let remaining = ui.get_data().metrics;
    assert_eq!(remaining.row_count(), 1);
    assert_eq!(remaining.row_data(0).unwrap().title, "GPU");
    brightness_levels(ui, &laptop);
    let mut lights = laptop.clone();
    lights
        .capabilities
        .iter_mut()
        .find(|c| c.kind == "rgb_effect")
        .unwrap()
        .current = json!("static");
    view::render_flyout(ui, &lights);
    for kind in ["rgb_effect", "keyboard_backlight"] {
        assert!(ui.get_data().shortcuts.iter().any(|r| r.name == kind));
    }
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
    assert!(local.graphics.service_needed && !local.graphics.authorize);
    for entry in local.shortcuts.iter() {
        let expected = if entry.name == "display_refresh_rate" {
            3
        } else {
            0
        };
        assert_eq!(entry.choices.row_count(), expected);
    }
    graphics_recovery(ui, laptop.clone());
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
    assert!(!blocked.graphics.authorize && !blocked.graphics.service_needed);
    assert_eq!(blocked.graphics.choices.row_count(), 0);
    alternatives(ui);
}

fn graphics_recovery(ui: &Flyout, mut state: Snapshot) {
    let index = state
        .capabilities
        .iter()
        .position(|cap| cap.kind == "gpu_switch")
        .unwrap();
    state.capabilities[index].status = Status::PermissionDenied;
    state.capabilities[index].condition = "ASUS control access denied".into();
    view::render_flyout(ui, &state);
    let denied = ui.get_data().graphics;
    assert_eq!(denied.status, "permission_denied");
    assert_eq!(denied.condition, "ASUS control access denied");
    assert!(denied.service_needed && !denied.authorize);
    assert_eq!(denied.choices.row_count(), 0);

    state.capabilities[index].status = Status::Conflict;
    view::render_flyout(ui, &state);
    let conflict = ui.get_data().graphics;
    assert_eq!(conflict.status, "conflict");
    assert!(!conflict.service_needed && !conflict.authorize);

    state.service = "ready".into();
    let cap = &mut state.capabilities[index];
    cap.status = Status::Available;
    cap.condition.clear();
    cap.current = json!(null);
    view::render_flyout(ui, &state);
    let missing = ui.get_data().graphics;
    assert_eq!(missing.current, "unknown");
    assert_eq!(missing.status, "unverified");
    assert_eq!(missing.hint, "gpu_not_verified");
    assert!(!missing.service_needed && !missing.authorize);
    assert_eq!(missing.choices.row_count(), 0);

    state.capabilities[index].current = json!("discrete");
    state.ac_connected = Some(false);
    view::render_flyout(ui, &state);
    let blocked = ui.get_data().graphics;
    assert_eq!(blocked.current, "discrete");
    assert_eq!(blocked.status, "blocked");
    assert_eq!(blocked.hint, "gpu_connect_ac");
    assert_eq!(blocked.choices.row_count(), 0);

    let mut mux_only = state.clone();
    let cap = &mut mux_only.capabilities[index];
    cap.current = json!("hybrid");
    cap.choices = vec!["hybrid".into(), "discrete".into()];
    view::render_flyout(ui, &mux_only);
    let blocked = ui.get_data().graphics;
    assert_eq!(blocked.status, "blocked");
    assert_eq!(blocked.hint, "gpu_connect_ac");
    assert_eq!(blocked.choices.row_count(), 0);
    mux_only.capabilities[index].choices.push("eco".into());
    view::render_flyout(ui, &mux_only);
    let battery = ui.get_data().graphics;
    assert_eq!(battery.status, "available");
    assert!(battery.choices.iter().any(|c| c.label == "eco"));
    assert!(!battery.offers_discrete);

    mux_only.ac_connected = None;
    view::render_flyout(ui, &mux_only);
    let unknown = ui.get_data().graphics;
    assert_eq!(unknown.hint, "gpu_power");
    assert_eq!(unknown.choices.row_count(), 0);
    mux_only.capabilities.push(Capability {
        kind: "gpu_policy".into(),
        current: json!("auto"),
        ..Default::default()
    });
    view::render_flyout(ui, &mux_only);
    let manual = ui.get_data().graphics;
    assert_eq!(manual.choices.row_count(), 1);
    let keep = manual.choices.row_data(0).unwrap();
    assert_eq!(keep.label, "hybrid");
    assert!(!keep.selected);

    state.ac_connected = Some(true);
    view::render_flyout(ui, &state);
    let restored = ui.get_data().graphics;
    assert_eq!(restored.status, "available");
    assert!(
        restored
            .choices
            .iter()
            .any(|c| c.label == "hybrid" && !c.selected)
    );
    let cap = &mut state.capabilities[index];
    cap.choices.clear();
    view::render_flyout(ui, &state);
    let empty = ui.get_data().graphics;
    assert_eq!(empty.status, "blocked");
    assert_eq!(empty.hint, "gpu_no_modes");
}

fn navigation(panel: &Flyout, app: &Rc<App>, ready: &Response) {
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
    assert_eq!(sections.row_count(), 3);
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
    panel.set_edit_fields(EditFields {
        value: "[invalid".into(),
        ..Default::default()
    });
    panel.invoke_finish_edit();
    assert!(!panel.get_validation_error().is_empty() && app.queued.borrow().is_none());
    app.hide_panel();
    app.show_panel(false).unwrap();
    assert_eq!(panel.get_editor(), "import");
    assert_eq!(panel.get_edit_fields().value, "[invalid");
    app.request_exit();
    assert!(panel.get_quitting() && panel.get_exit_warning().draft);
    panel.invoke_back();
    assert!(!panel.get_quitting());
    assert_eq!(panel.get_edit_fields().value, "[invalid");
    // Losing the service on this machine must preserve the user's TOML,
    // even though profiles are not in the local reader's navigation.
    let mut fallback = ready.clone();
    let local = fallback.snapshot.as_mut().unwrap();
    local.service = "local".into();
    local.profiles.clear();
    local.automation = Default::default();
    app.receive(Request::new(Action::Status), fallback);
    assert!(panel.get_local() && panel.get_draft_blocked());
    assert_eq!(panel.get_page(), "profiles");
    assert_eq!(panel.get_edit_fields().value, "[invalid");
    panel.invoke_finish_edit();
    assert!(app.queued.borrow().is_none());
    panel.invoke_rescan();
    assert_eq!(app.queued.take(), Some(Request::new(Action::Probe)));
    app.receive(Request::new(Action::Probe), ready.clone());
    assert!(!panel.get_draft_blocked());
    assert_eq!(panel.get_edit_fields().value, "[invalid");
    panel.invoke_back();
    assert!(panel.get_editor().is_empty() && panel.get_validation_error().is_empty());
    assert_eq!(panel.get_page(), "profiles");
    panel.invoke_back();
    assert_eq!(panel.get_page(), "overview");
    panel.invoke_navigate("settings".into());
    panel.invoke_navigate("about".into());
    app.receive(Request::new(Action::Status), Response::new(5, "Offline"));
    assert_eq!(panel.get_page(), "about");
    panel.invoke_back();
    assert_eq!(panel.get_page(), "settings");
    app.receive(Request::new(Action::Status), ready.clone());
    panel.invoke_navigate("updates".into());
    panel.set_proxy_draft("http://gateway:8080".into());
    app.hide_panel();
    app.show_panel(false).unwrap();
    assert_eq!(panel.get_page(), "updates");
    assert_eq!(panel.get_proxy_draft(), "http://gateway:8080");
    panel.invoke_back();
    assert_eq!(panel.get_page(), "settings");
    assert!(panel.get_unsaved_proxy() && app.unsaved(panel));
    app.request_exit();
    assert!(panel.get_exit_warning().draft);
    panel.invoke_back();
    app.preferences().unwrap();
    assert_eq!(panel.get_proxy_draft(), "http://gateway:8080");
    panel.set_proxy_draft(panel.get_http_proxy());
    panel.invoke_back();
    panel.invoke_navigate("share".into());
    panel.set_share_editing(true);
    let mut options = panel.get_share_options();
    options.die = "A-die".into();
    panel.set_share_options(options);
    panel.invoke_back();
    assert_eq!(panel.get_page(), "share");
    assert!(!panel.get_share_editing());
    assert_eq!(panel.get_share_options().die, "A-die");
    panel.invoke_back();
    assert!(panel.get_share_options().die.is_empty());
    assert_eq!(panel.get_page(), "overview");
}

fn results(panel: &Flyout, app: &Rc<App>, ready: &Response) {
    let mut change = Request::new(Action::Set {
        change: crate::core::Change {
            kind: "gpu_switch".into(),
            device: Some("system".into()),
            value: json!("discrete"),
        },
    });
    change.confirmed = true;
    let mut reply = ready.clone();
    reply.code = 7;
    reply.success = false;
    reply.message = "Restart to verify the requested graphics mode".into();
    reply.data = json!([{"kind":"gpu_switch","device":"system","previous":"hybrid","desired":"discrete","actual":"hybrid","status":"pending_reboot"}]);
    app.receive(change.clone(), reply);
    assert!(panel.get_showing_result() && app.dialog());
    assert!(panel.get_preview().is_empty() && !panel.get_confirmable());
    let receipt = panel.get_last_change();
    assert_eq!(receipt.status, "pending_reboot");
    let gpu = receipt.entries.row_data(0).unwrap();
    assert_eq!(gpu.requested, "discrete");
    assert_eq!(gpu.reported, "hybrid");
    app.receive(Request::new(Action::Status), Response::new(5, "Offline"));
    assert!(panel.get_showing_result());
    panel.invoke_answer(true);
    assert!(!app.dialog() && app.queued.borrow().is_none());
    app.receive(Request::new(Action::Status), ready.clone());
    assert_eq!(panel.get_last_change(), receipt);

    // A failed operation that arrives after dismissal must remain visible.
    let epoch = app.panel_epoch.get();
    app.hide_panel();
    let mut failed = ready.clone();
    failed.code = 10;
    failed.success = false;
    failed.message = "Readback mismatch".into();
    failed.data = json!([
        {"kind":"battery_charge_limit","device":"BAT0","desired":75,"actual":80,"status":"restored"},
        {"kind":"battery_charge_limit","device":"BAT1","desired":60,"actual":null,"status":"unverified","error":"Readback mismatch"},
        {"kind":"display_brightness","device":"internal","desired":65,"actual":75,"status":"skipped"}
    ]);
    let mut batch = Request::new(Action::ProfileApply {
        name: "Travel".into(),
    });
    batch.confirmed = true;
    app.receive_for_epoch(epoch, batch, failed);
    app.show_panel(false).unwrap();
    let result = panel.get_last_change();
    assert!(panel.get_showing_result());
    assert_eq!(result.profile, "Travel");
    let row = |i| result.entries.row_data(i).unwrap();
    assert_eq!(row(0).reported, "80%");
    assert_eq!(row(0).status, "restored");
    assert_eq!(row(1).error, "Readback mismatch");
    assert!(row(1).reported.is_empty() && row(2).reported.is_empty());
    panel.invoke_back();
    assert!(!app.dialog() && app.queued.borrow().is_none());
    let mut other = ready.clone();
    other.snapshot.as_mut().unwrap().device.model = "Another PC".into();
    app.receive(Request::new(Action::Status), other);
    assert!(panel.get_last_change().status.is_empty());
    app.receive(Request::new(Action::Status), ready.clone());
}

fn quick_level_guards(panel: &Flyout, app: &Rc<App>, ready: &Response) {
    let token = panel
        .get_data()
        .shortcuts
        .iter()
        .find(|row| row.name == "display_brightness")
        .unwrap()
        .choices
        .iter()
        .find(|c| c.label == "40%")
        .unwrap()
        .token;
    let poll = Request::new(Action::Status);

    // A change detected during a background read must cancel the gesture
    // before it can even request a preview.
    panel.invoke_adjust(token.clone());
    assert!(app.queued.borrow().as_ref().unwrap().dry_run);
    let mut newer = ready.clone();
    let state = newer.snapshot.as_mut().unwrap();
    state
        .capabilities
        .iter_mut()
        .find(|cap| cap.kind == "display_brightness")
        .unwrap()
        .current = json!(60);
    app.receive(poll.clone(), newer);
    assert!(app.queued.borrow().is_none() && !panel.get_busy());
    assert!(!panel.get_error().is_empty());
    panel.set_error("".into());
    app.receive(poll.clone(), ready.clone());

    let mut preview = ready.clone();
    preview.data = json!([{"kind":"display_brightness","device":"internal","status":"preview",
        "previous":75, "desired":40, "actual":75, "override_minutes":15}]);
    panel.invoke_adjust(token.clone());
    let request = app.queued.take().unwrap();
    app.receive(request, preview.clone());
    assert!(panel.get_confirmable() && !panel.get_preview().is_empty());
    assert!(app.queued.borrow().is_none());
    panel.invoke_answer(false);

    // Hiding the panel invalidates an outstanding inline preview too.
    preview.data[0]
        .as_object_mut()
        .unwrap()
        .remove("override_minutes");
    let epoch = app.panel_epoch.get();
    panel.invoke_adjust(token.clone());
    let request = app.queued.take().unwrap();
    app.hide_panel();
    app.show_panel(false).unwrap();
    app.receive_for_epoch(epoch, request, preview);
    assert!(!panel.get_busy() && !app.dialog() && app.queued.borrow().is_none());
    assert!(panel.get_undo_change().kind.is_empty());
    app.receive(poll.clone(), ready.clone());

    // A completed receipt survives dismissal without carrying any permission
    // to write. Reopening and undoing must still queue a dry run.
    let mut preview = ready.clone();
    preview.data = json!([{"kind":"display_brightness","device":"internal","status":"preview",
        "previous":75, "desired":40, "actual":75}]);
    panel.invoke_adjust(token);
    app.receive(app.queued.take().unwrap(), preview.clone());
    let write = app.queued.take().unwrap();
    assert!(write.confirmed && !write.dry_run);
    let state = preview.snapshot.as_mut().unwrap();
    state.revision += 1;
    state
        .capabilities
        .iter_mut()
        .find(|c| c.kind == "display_brightness")
        .unwrap()
        .current = json!(40);
    preview.data[0]["status"] = json!("verified");
    preview.data[0]["actual"] = json!(40);
    app.receive(write, preview.clone());
    let receipt = panel.get_undo_change();
    assert_eq!(receipt.previous, "75%");
    assert_eq!(receipt.next, "40%");
    app.hide_panel();
    app.show_panel(false).unwrap();
    app.receive(poll.clone(), preview);
    assert_eq!(panel.get_undo_change(), receipt);
    panel.invoke_undo_level();
    let undo = app.queued.take().unwrap();
    assert!(undo.dry_run && !undo.confirmed);
    assert!(matches!(undo.action, Action::Set { change } if change.value == 75));
    assert!(panel.get_undo_change().kind.is_empty());
    app.receive(poll, ready.clone());
}

fn tuning(panel: &Flyout, app: &Rc<App>, ready: &Response) {
    let brightness = panel
        .get_data()
        .shortcuts
        .iter()
        .find(|r| r.name == "display_brightness")
        .unwrap();
    panel.invoke_submit(
        brightness
            .choices
            .iter()
            .find(|c| c.label == "40%")
            .unwrap()
            .token,
    );
    let request = app.queued.take().unwrap();
    assert!(request.dry_run && !request.confirmed);
    let mut reply = ready.clone();
    reply.data = json!([{
        "kind":"display_brightness","device":"internal","previous":75,"desired":40,"status":"preview"
    }]);
    app.receive(request.clone(), reply.clone());
    assert!(panel.get_confirmable());
    assert_eq!(panel.get_levels().previous, "75%");
    assert_eq!(panel.get_levels().checked, 39);
    assert_eq!(panel.get_levels().labels.row_count(), 100);
    panel.invoke_tune(49, false);
    assert!(!app.recheck.running() && !panel.get_confirmable());
    panel.invoke_answer(true);
    assert!(app.queued.borrow().is_none());
    panel.invoke_tune(74, true);
    assert!(!app.recheck.running() && !panel.get_confirmable());
    panel.invoke_tune(54, true);
    assert!(app.recheck.running());
    app.recheck.stop();
    app.recheck_level();
    let next = app.queued.take().unwrap();
    assert!(next.dry_run && !next.confirmed);
    assert!(matches!(&next.action, Action::Set { change } if change.value==55));
    let mut refreshed = reply.clone();
    refreshed.data[0]["desired"] = json!(55);
    app.receive(next.clone(), refreshed);
    assert_eq!(panel.get_levels().checked, 54);
    assert!(panel.get_confirmable());
    panel.invoke_answer(true);
    let write = app.queued.take().unwrap();
    assert_eq!(write.action, next.action);
    assert!(write.confirmed && !write.dry_run);
    assert_eq!(
        write.expected_revision,
        Some(ready.snapshot.as_ref().unwrap().revision)
    );
    assert_eq!(panel.get_levels().labels.row_count(), 0);
    // Cancelling also drops any pending debounce. When a setting affects a
    // rule, present the full warning instead of the compact adjustment sheet.
    app.receive(request.clone(), reply.clone());
    panel.invoke_tune(63, true);
    panel.invoke_answer(false);
    assert!(!app.recheck.running() && app.pending.borrow().is_none());
    for reading in [false, true] {
        app.receive(request.clone(), reply.clone());
        panel.invoke_tune(54, true);
        app.recheck.stop();
        app.recheck_level();
        assert!(panel.get_busy());
        let epoch = app.panel_epoch.get();
        if reading {
            // Simulate an already dispatched preview.
            app.queued.take().unwrap();
        }
        panel.invoke_back();
        assert!(app.queued.borrow().is_none() && !app.dialog());
        if reading {
            app.receive_for_epoch(epoch, next.clone(), reply.clone());
        }
        assert!(!panel.get_busy() && !app.dialog() && app.pending.borrow().is_none());
    }
    app.receive(request.clone(), reply.clone());
    panel.invoke_tune(54, true);
    app.recheck.stop();
    app.snapshot
        .borrow_mut()
        .as_mut()
        .unwrap()
        .capabilities
        .iter_mut()
        .find(|c| c.kind == "display_brightness")
        .unwrap()
        .choices = vec!["40".into()];
    app.recheck_level();
    assert!(!app.dialog() && !panel.get_error().is_empty());
    assert!(app.queued.borrow().is_none());
    panel.set_error("".into());
    reply.data[0]["override_minutes"] = json!(15);
    app.receive(request, reply);
    assert!(panel.get_preview().contains("15"));
    assert_eq!(panel.get_levels().labels.row_count(), 0);
    panel.invoke_answer(false);
    app.receive(Request::new(Action::Status), ready.clone());
}

fn battery_navigation(panel: &Flyout, app: &Rc<App>, mut reply: Response) {
    let s = reply.snapshot.as_mut().unwrap();
    fixture::thinkpad(s);
    s.batteries[0].full_wh = Some(30.);
    s.batteries[0].percent = Some(80.);
    let mut battery = s.batteries[0].clone();
    battery.id = "BAT1".into();
    battery.full_wh = Some(60.);
    battery.percent = Some(20.);
    s.batteries.push(battery);
    let mut pair = s
        .capabilities
        .iter()
        .find(|c| c.kind == "battery_charge_threshold")
        .unwrap()
        .clone();
    pair.device = "BAT1".into();
    pair.current = json!([55, 95]);
    pair.id.push_str(".BAT1");
    s.capabilities.push(pair);
    app.receive(Request::new(Action::Status), reply.clone());
    assert_eq!(panel.get_data().battery, "40%");
    panel.invoke_locate("battery_charge_threshold".into(), "BAT1".into());
    let check = || {
        assert_eq!(panel.get_page(), "battery");
        assert!(!panel.get_missing_target());
        assert!(
            panel
                .get_selected_rows()
                .row_data(0)
                .unwrap()
                .detail
                .contains("BAT1")
        );
        assert!(panel.get_rows().iter().all(|r| !r.detail.contains("BAT1")));
    };
    check();
    let s = reply.snapshot.as_mut().unwrap();
    s.capabilities.reverse();
    s.batteries[1].full_wh = None;
    app.receive(Request::new(Action::Status), reply.clone());
    assert_eq!(panel.get_data().battery, "80% / 20%");
    check();
    let s = reply.snapshot.as_mut().unwrap();
    s.capabilities.retain(|c| c.device != "BAT1");
    s.batteries.pop();
    for _ in 0..2 {
        reply.snapshot.as_mut().unwrap().timestamp += 1;
        app.receive(Request::new(Action::Status), reply.clone());
    }
    assert!(panel.get_missing_target());
    assert_eq!(panel.get_selected_rows().row_count(), 0);
    panel.invoke_back();
    assert_eq!(panel.get_page(), "overview");
    assert!(!panel.get_missing_target() && panel.get_target().kind.is_empty());
}

fn thresholds(panel: &Flyout, app: &Rc<App>, mut ready: Response) {
    fixture::thinkpad(ready.snapshot.as_mut().unwrap());
    app.receive(Request::new(Action::Status), ready.clone());
    panel.invoke_navigate("battery".into());
    let pair = panel
        .get_rows()
        .iter()
        .find(|r| r.name == "battery_charge_threshold")
        .unwrap();
    panel.invoke_submit(
        pair.choices
            .iter()
            .find(|c| c.label == "custom")
            .unwrap()
            .token,
    );
    let mut fields = panel.get_edit_fields();
    assert_eq!(fields.value, "40");
    assert_eq!(fields.upper, "80");
    fields.value = "85".into();
    panel.set_edit_fields(fields.clone());
    panel.invoke_finish_edit();
    assert_eq!(panel.get_validation_error(), "threshold_order");
    assert!(app.queued.borrow().is_none());
    fields.upper = "90".into();
    panel.set_edit_fields(fields.clone());
    app.receive(Request::new(Action::Status), Response::new(5, "Offline"));
    assert!(!panel.get_online() && panel.get_page() == "battery");
    assert_eq!(panel.get_connection_error(), "Offline");
    assert!(panel.get_draft_blocked());
    panel.invoke_finish_edit();
    assert!(app.queued.borrow().is_none());
    app.receive(Request::new(Action::Status), ready.clone());
    assert!(panel.get_error().is_empty());
    assert_eq!(panel.get_edit_fields(), fields);
    panel.invoke_finish_edit();
    let request = app.queued.take().unwrap();
    assert!(request.dry_run);
    assert!(matches!(&request.action, Action::Set { change } if change.value == json!([85,90])));
    ready.data = json!([{
        "kind":"battery_charge_threshold", "device":"BAT0",
        "previous":[40,80],"desired":[85,90],"status":"preview","override_minutes":15
    }]);
    for (key, value) in [
        ("device", json!("BAT1")),
        ("previous", json!([42, 80])),
        ("desired", json!([85, 100])),
    ] {
        let mut wrong = ready.clone();
        wrong.data[0][key] = value;
        app.receive(request.clone(), wrong);
        assert!(!panel.get_confirmable() && app.pending.borrow().is_none());
        panel.invoke_answer(false);
    }
    app.receive(request.clone(), ready.clone());
    assert!(panel.get_confirmable());
    assert!(panel.get_preview().contains("15"));
    assert!(panel.get_preview().contains("40 – 80%") && panel.get_preview().contains("85 – 90%"));
    let mut local = ready.clone();
    local.snapshot.as_mut().unwrap().service = "local".into();
    app.receive(Request::new(Action::Status), local);
    assert!(panel.get_draft_blocked() && !panel.get_confirmable());
    assert!(panel.get_preview().is_empty() && app.pending.borrow().is_none());
    panel.invoke_answer(true);
    panel.invoke_finish_edit();
    assert!(app.queued.borrow().is_none());
    app.receive(Request::new(Action::Status), ready.clone());
    assert!(!panel.get_draft_blocked() && !panel.get_confirmable());
    assert_eq!(panel.get_edit_fields(), fields);
    panel.invoke_finish_edit();
    assert_eq!(app.queued.take(), Some(request.clone()));
    app.receive(request.clone(), ready.clone());
    let mut gap = ready.clone();
    gap.snapshot
        .as_mut()
        .unwrap()
        .capabilities
        .retain(|c| c.kind != "battery_charge_threshold");
    app.receive(Request::new(Action::Status), gap);
    assert!(!panel.get_confirmable() && app.pending.borrow().is_none());
    assert_eq!(panel.get_edit_fields(), fields);
    assert_eq!(panel.get_page(), "battery");
    app.receive(Request::new(Action::Status), ready.clone());
    panel.invoke_finish_edit();
    assert_eq!(app.queued.take(), Some(request.clone()));
    app.receive(request, ready);
    assert!(panel.get_confirmable());
    app.hide_panel();
    app.show_panel(false).unwrap();
    assert!(!panel.get_confirmable() && panel.get_preview().is_empty());
    assert!(app.pending.borrow().is_none());
    assert_eq!(panel.get_edit_fields(), fields);
    let mut replacement = Response::new(0, "OK");
    let mut other = app.snapshot.borrow().clone().unwrap();
    other.motherboard.model = "Different machine".into();
    replacement.snapshot = Some(other);
    app.receive(Request::new(Action::Status), replacement);
    assert!(panel.get_editor().is_empty() && !app.dialog());
    assert_eq!(panel.get_edit_fields(), EditFields::default());
    panel.invoke_back();
}

fn automation(panel: &Flyout, app: &Rc<App>, mut ready: Response) {
    let status = &mut ready.snapshot.as_mut().unwrap().automation;
    status.config_revision = 13;
    status.automatic_profiles = vec!["balanced".into()];
    app.receive(Request::new(Action::Status), ready.clone());
    panel.invoke_navigate("automation".into());
    let button = |key: &str| {
        panel
            .get_rows()
            .iter()
            .find_map(|r| r.choices.iter().find(|c| c.label == key))
    };
    assert!(button("enable").is_none());
    panel.invoke_submit(button("create_rule").unwrap().token);
    let fields = EditFields {
        value: "Travel".into(),
        event: 2,
        threshold: "25".into(),
        restore: "40".into(),
        delay: "2.175".into(),
        cooldown: "30".into(),
        ..Default::default()
    };
    panel.set_edit_fields(fields.clone());
    panel.invoke_finish_edit();
    let request = app.queued.take().unwrap();
    assert!(request.dry_run);
    let Action::RuleSave {
        previous: None,
        rule,
        revision: 13,
    } = request.action.clone()
    else {
        panic!("The first rule must preview against the edit revision")
    };
    assert_eq!(rule.duration_ms, Some(2175));
    assert_eq!(rule.cooldown_ms, Some(30000));
    assert_eq!(rule.restore_threshold, Some(40.));
    assert_eq!(rule.profile, "balanced");
    let mut preview = ready.clone();
    preview.data = json!({"command":"create_rule","rule":rule,"changes":[
        {"kind":"performance_profile","device":"system","value":"balanced"}
    ]});
    let mut mismatch = preview.clone();
    mismatch.data["rule"]["name"] = "Other".into();
    app.receive(request.clone(), mismatch);
    assert!(!panel.get_confirmable() && app.pending.borrow().is_none());
    panel.invoke_answer(false);
    app.receive(request.clone(), preview.clone());
    assert!(panel.get_confirmable() && panel.get_preview().contains("Travel"));
    panel.invoke_answer(false);
    assert_eq!(panel.get_edit_fields(), fields);
    assert!(app.pending.borrow().is_none());
    panel.invoke_finish_edit();
    app.receive(app.queued.take().unwrap(), preview);
    panel.invoke_answer(true);
    let write = app.queued.take().unwrap();
    assert!(write.confirmed && !write.dry_run);
    assert_eq!(write.action, request.action);
    assert_eq!(
        write.expected_revision,
        Some(ready.snapshot.as_ref().unwrap().revision)
    );
    let status = &mut ready.snapshot.as_mut().unwrap().automation;
    status.config_revision += 1;
    status.rules.push(rule.name.clone());
    status.rule_details.push(crate::core::RuleStatus {
        rule: rule.clone(),
        error: None,
    });
    app.receive_for_epoch(app.panel_epoch.get(), write, ready.clone());
    assert!(!app.dialog() && button("enable").is_some());
    panel.invoke_submit(button("edit_rule").unwrap().token);
    assert_eq!(panel.get_edit_fields(), fields);
    panel.invoke_finish_edit();
    let edit = app.queued.take().unwrap();
    assert!(
        matches!(edit.action, Action::RuleSave { previous: Some(ref name), revision: 14, .. } if name == "Travel")
    );
    app.receive_for_epoch(
        app.panel_epoch.get(),
        edit,
        Response::new(4, "Authorization required"),
    );
    assert_eq!(panel.get_validation_error(), "Authorization required");
    assert_eq!(panel.get_edit_fields(), fields);
    let status = &mut ready.snapshot.as_mut().unwrap().automation;
    status.config_revision += 1;
    status.enabled = true;
    status.paused = true;
    app.receive(Request::new(Action::Status), ready.clone());
    panel.invoke_finish_edit();
    assert!(!panel.get_validation_error().is_empty() && app.queued.borrow().is_none());
    panel.invoke_back();
    assert!(button("disable").is_some() && button("resume").is_some());
    panel.invoke_submit(button("delete").unwrap().token);
    let delete = app.queued.take().unwrap();
    assert!(matches!(
        delete.action,
        Action::RuleDelete { revision: 15, .. }
    ));
    ready.data = json!({"command":"delete_rule", "rule":rule, "changes":[]});
    app.receive(delete, ready);
    let details = panel.get_preview();
    let warning = panel
        .global::<super::Words>()
        .invoke_title("delete_last_rule".into());
    assert!(panel.get_confirmable());
    assert!(details.contains("Travel") && details.contains("25%") && details.contains("40%"));
    assert!(details.contains("2.175s") && details.contains("30s"));
    assert!(details.ends_with(warning.as_str()));
    panel.invoke_answer(false);
    panel.invoke_back();
    app.feedback.stop();
    panel.set_message("".into());
    panel.set_error("".into());
}

fn profiles(panel: &Flyout, app: &Rc<App>, mut ready: Response) {
    ready.snapshot.as_mut().unwrap().automation.config_revision = 12;
    app.receive(Request::new(Action::Status), ready.clone());
    panel.invoke_navigate("profiles".into());
    let capture = panel
        .get_rows()
        .iter()
        .find_map(|row| row.choices.iter().find(|item| item.label == "capture"))
        .unwrap();
    panel.invoke_submit(capture.token);
    assert_eq!(panel.get_editor(), "profile");
    let fields = panel.get_profile_fields();
    assert!(fields.row_count() >= 3);
    assert_eq!(fields.row_data(fields.row_count() - 1).unwrap().selected, 0);
    for i in 1..fields.row_count() {
        let mut field = fields.row_data(i).unwrap();
        field.selected = 0;
        fields.set_row_data(i, field);
    }
    panel.set_edit_fields(EditFields {
        value: "Work day".into(),
        ..Default::default()
    });
    panel.invoke_finish_edit();
    let req = app.queued.take().unwrap();
    let Action::ProfileSave {
        previous: None,
        toml,
        revision: 12,
    } = &req.action
    else {
        panic!("Expected new profile")
    };
    let profile = crate::core::profile::Profile::parse(toml).unwrap();
    assert_eq!(profile.name, "Work day");
    assert_eq!(profile.changes().unwrap().len(), 1);
    assert!(profile.lighting.is_none());
    let mut preview = ready.clone();
    preview.data = json!({"profile":profile,"rules":[],"pause":false,"previous":null});
    let mut bad = preview.clone();
    bad.data["rules"] = json!(["Unrelated"]);
    app.receive(req.clone(), bad);
    assert!(!panel.get_confirmable() && app.pending.borrow().is_none());
    panel.invoke_answer(false);
    panel.invoke_finish_edit();
    app.receive(app.queued.take().unwrap(), preview);
    assert!(panel.get_preview().contains("Work day") && panel.get_confirmable());
    assert_eq!(panel.get_confirmation(), "save");
    panel.invoke_answer(true);
    assert!(app.writing());
    app.request_exit();
    assert!(panel.window().is_visible() && app.writing());
    let write = app.queued.take().unwrap();
    assert!(write.confirmed && !write.dry_run && write.action == req.action);
    assert_eq!(
        write.expected_revision,
        Some(ready.snapshot.as_ref().unwrap().revision)
    );
    let state = ready.snapshot.as_mut().unwrap();
    state.profiles.push(profile.name.clone());
    state.automation.config_revision += 1;
    app.receive_for_epoch(app.panel_epoch.get(), write, ready.clone());
    assert!(panel.get_editor().is_empty() && !app.writing());

    let mut show = ready.clone();
    show.data = json!(toml);
    app.receive(
        Request::new(Action::ProfileShow { name: profile.name }),
        show,
    );
    assert_eq!(panel.get_editor(), "profile");
    assert_eq!(panel.get_edit_fields().value, "Work day");
    assert_eq!(panel.get_profile_fields().row_data(1).unwrap().selected, 0);
    // An external edit must never redirect a previously opened draft.
    ready.snapshot.as_mut().unwrap().automation.config_revision += 1;
    app.receive(Request::new(Action::Status), ready);
    panel.invoke_finish_edit();
    assert_eq!(panel.get_validation_error(), "profile_stale");
    assert!(app.queued.borrow().is_none());
    panel.invoke_back();
    panel.invoke_back();
    assert_eq!(panel.get_page(), "overview");
    panel.set_message("".into());
}

fn service_recovery(panel: &Flyout, app: &Rc<App>, ready: &Response) {
    // The simulation has no system service, so a stale click only probes.
    panel.invoke_start_service();
    assert_eq!(app.queued.take(), Some(Request::new(Action::Probe)));
    app.receive(Request::new(Action::Probe), ready.clone());
    let mut local = ready.clone();
    let state = local.snapshot.as_mut().unwrap();
    state.simulated = false;
    state.service = "local".into();
    let poll = Request::new(Action::Status);
    app.receive(poll.clone(), local);
    assert!(!panel.get_busy() && app.queued.borrow().is_none());
    panel.invoke_start_service();
    if panel.get_can_start_service() {
        assert!(app.flight.get() == super::Flight::StartQueued);
        assert!(panel.get_busy() && app.queued.borrow().is_none());
        // A prior click cannot authorize after closing and reopening the tray.
        let epoch = app.panel_epoch.get();
        app.hide_panel();
        app.show_panel(false).unwrap();
        app.complete(epoch, poll, ready.clone());
        assert!(app.flight.get() == super::Flight::Idle && !panel.get_busy());
        app.flight.set(super::Flight::Poll);
    } else {
        assert_eq!(app.queued.take(), Some(Request::new(Action::Probe)));
        app.receive(poll, ready.clone());
    }
}

fn interactions(panel: &Flyout, app: &Rc<App>, state: Snapshot) {
    // Hold the queue behind a synthetic poll so no callback can start real IPC.
    app.flight.set(super::Flight::Poll);
    let revision = state.revision;
    let mut ready = Response::new(0, "OK");
    ready.snapshot = Some(state);
    app.receive(Request::new(Action::Status), ready.clone());
    service_recovery(panel, app, &ready);
    panel.set_error("Hardware access denied".into());
    app.receive(Request::new(Action::Status), Response::new(5, "Offline"));
    assert_eq!(panel.get_connection_error(), "Offline");
    assert_eq!(panel.get_error(), "Hardware access denied");
    app.receive(Request::new(Action::Status), ready.clone());
    assert!(panel.get_connection_error().is_empty());
    assert_eq!(panel.get_error(), "Hardware access denied");
    panel.set_error("".into());
    for (charging, gpu) in [(true, false), (false, true), (true, true)] {
        let policy = crate::daemon::DesktopPolicy {
            gpu,
            charging,
            busy: false,
        };
        app.show_exit_warning(panel, policy, false);
        assert!(app.dialog() && panel.get_quitting() && !panel.get_confirmable());
        assert_eq!(panel.get_exit_warning().gpu, gpu);
        assert_eq!(panel.get_exit_warning().charging, charging);
        panel.invoke_answer(false);
        assert!(!app.dialog() && app.queued.borrow().is_none());
    }
    navigation(panel, app, &ready);
    results(panel, app, &ready);
    quick_level_guards(panel, app, &ready);
    tuning(panel, app, &ready);
    battery_navigation(panel, app, ready.clone());
    thresholds(panel, app, ready.clone());
    automation(panel, app, ready.clone());
    profiles(panel, app, ready.clone());
    app.receive(Request::new(Action::Status), ready.clone());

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
    assert!(!app.dialog() && app.pending.borrow().is_none());
    panel.invoke_navigate("gpu".into());
    app.receive(submit(), preview.clone());
    assert!(panel.get_confirmable() && panel.get_gpu_warning() && panel.get_risky());
    assert_eq!(panel.get_graphics_review().previous, "hybrid");
    assert_eq!(panel.get_graphics_review().target, "eco");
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
    ready.data = json!([{"kind":"gpu_switch","device":"system","previous":"hybrid","desired":"eco","actual":"eco","status":"verified"}]);
    app.receive_for_epoch(epoch, write, ready);
    assert!(panel.get_message().is_empty());
    assert_eq!(
        app.snapshot.borrow().as_ref().unwrap().revision,
        revision + 1
    );

    app.show_panel(false).unwrap();
    assert_eq!(panel.get_message(), "verified");
    assert_eq!(
        panel
            .get_last_change()
            .entries
            .row_data(0)
            .unwrap()
            .reported,
        "eco"
    );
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
    assert_eq!(
        view::editor_levels(&state, &state.capabilities[index]).unwrap(),
        [20, 41, 88]
    );
    view::render_flyout(ui, &state);
    let row = ui.get_data().shortcuts.row_data(1).unwrap();
    assert_eq!(row.value, "37%");
    assert!(!row.has_preset);
    assert_eq!(row.level, 17. / 21.);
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
    assert_eq!(updated.level, 2.);
    state.capabilities[index].verified = false;
    assert!(
        view::editor_levels(&state, &state.capabilities[index])
            .unwrap()
            .is_empty()
    );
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

#[test]
fn precise_levels_respect_steps_power_source_and_charge_start() {
    let (mut state, _) = fixture::sample().unwrap();
    fixture::flow_power(&mut state);
    let rail = state
        .capabilities
        .iter()
        .position(|c| c.device == "ppt_pl1_spl")
        .unwrap();
    let levels = |s: &Snapshot| view::editor_levels(s, &s.capabilities[rail]);
    state.capabilities[rail].step = Some(9);
    assert_eq!(levels(&state).unwrap(), [15, 24, 33, 42, 51]);
    state.ac_connected = Some(false);
    assert!(levels(&state).unwrap().is_empty());
    state.ac_connected = Some(true);
    state.capabilities[rail].step = Some(0);
    assert!(levels(&state).is_none());
    state.capabilities[rail].step = Some(1);
    state.capabilities[rail].max = Some(i64::MAX);
    assert!(levels(&state).is_none());
    fixture::thinkpad(&mut state);
    let limit = state
        .capabilities
        .iter()
        .find(|c| c.kind == "battery_charge_limit")
        .unwrap();
    let supported = view::editor_levels(&state, limit).unwrap();
    assert_eq!(supported.first(), Some(&41));
    assert_eq!(supported.last(), Some(&100));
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

    // A temporary disconnect must not transfer a hidden preference to another pack.
    let hidden = view::shortcuts::edit(ui, "charge/BAT0", "toggle").unwrap();
    view::shortcuts::install(ui, &hidden);
    let mut disconnected = state.clone();
    disconnected.capabilities.retain(|c| c.device != "BAT0");
    view::render_flyout(ui, &disconnected);
    assert!(view::shortcuts::edit(ui, "charge/BAT0", "toggle").is_none());
    let moved = view::shortcuts::edit(ui, "charge/BAT1", "down").unwrap();
    view::shortcuts::install(ui, &moved);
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
    assert!(
        ui.get_home_items()
            .iter()
            .any(|i| i.device == "BAT0" && i.hidden && i.kind == "battery_charge_limit")
    );
    assert!(!ui.get_home_visible().iter().any(|i| i.device == "BAT0"));
    assert!(ui.get_home_visible().iter().any(|i| i.device == "BAT1"));
    view::shortcuts::install(ui, &[]);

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
