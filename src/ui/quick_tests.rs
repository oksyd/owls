//! Exercise shortcuts and page navigation on the same software window.
use super::{Activity, App, EditFields, Flight, Flyout, ResultView, fixture, view};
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
    assert_eq!(original.mode.choices.row_count(), 3);
    assert!(original.mode.choices.row_data(1).unwrap().selected);
    assert_eq!(original.graphics.current, "hybrid");
    assert_eq!(original.graphics.choices.row_count(), 4);
    assert_eq!(original.shortcuts.row_count(), 5);
    let brightness = original.shortcuts.row_data(1).unwrap();
    assert_eq!(brightness.level, 75.);
    assert_eq!(brightness.choices.row_data(0).unwrap().label, "1%");
    assert_eq!(brightness.choices.row_data(99).unwrap().label, "100%");
    for (i, (page, value, count)) in [
        ("display", "240 Hz", 3),
        ("display", "75%", 100),
        ("battery", "80%", 3),
        ("light", "backlight_mid", 4),
        ("display", "enabled", 2),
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

    // Telemetry updates must not recreate button repeaters.
    laptop.cpu.temperature_celsius = None;
    laptop.gpu[0].state = "suspended".into();
    laptop.sensors.last_mut().unwrap().status = "cached".into();
    view::render_flyout(ui, &laptop);
    let next = ui.get_data();
    assert!(original.mode.choices == next.mode.choices);
    assert!(original.graphics.choices == next.graphics.choices);
    assert!(original.shortcuts == next.shortcuts);
    assert!(brightness.choices == next.shortcuts.row_data(1).unwrap().choices);

    let mut optional_only = laptop.clone();
    optional_only
        .capabilities
        .retain(|c| c.kind == "display_panel_overdrive");
    view::render_flyout(ui, &optional_only);
    assert_eq!(ui.get_home_visible().row_count(), 0);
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

fn navigation_cycles(panel: &Flyout, app: &Rc<App>) {
    panel.invoke_navigate("all".into());
    panel.set_tool_query("settings".into());
    panel.invoke_navigate("settings".into());
    let depth = app.trail.borrow().len();
    for _ in 0..3 {
        panel.invoke_navigate("updates".into());
        panel.invoke_navigate("settings".into());
        assert_eq!(app.trail.borrow().len(), depth);
        panel.invoke_navigate("all".into());
        assert!(panel.get_tool_query().is_empty());
        panel.set_tool_query("settings".into());
        panel.invoke_navigate("settings".into());
        assert_eq!(app.trail.borrow().len(), depth);
    }
    panel.invoke_back();
    assert_eq!(panel.get_page(), "all");
    assert_eq!(panel.get_tool_query(), "settings");
    panel.invoke_back();
    assert_eq!(panel.get_page(), "overview");
    assert!(app.trail.borrow().is_empty());
}

fn navigation(panel: &Flyout, app: &Rc<App>, ready: &Response) {
    assert!(panel.window().is_visible() && panel.get_online());
    panel.invoke_navigate("overview".into());
    assert_eq!(panel.get_page(), "overview");
    assert_eq!(panel.get_panel_height(), 296.);
    assert!(!panel.get_pinned() && !panel.get_expanded());

    // Explicitly revealing quick controls returns a pinned panel to its root.
    panel.set_pinned(true);
    panel.invoke_navigate("settings".into());
    assert_eq!(panel.get_page(), "settings");
    app.quick_controls();
    assert_eq!(panel.get_page(), "overview");
    assert!(panel.get_pinned() && app.trail.borrow().is_empty());
    panel.set_pinned(false);
    navigation_cycles(panel, app);

    // Navigating in the directory preserves the return path across polls.
    panel.invoke_navigate("all".into());
    assert_eq!(panel.get_page(), "all");
    assert_eq!(panel.get_panel_height(), 498.);
    panel.set_tool_query("brightness".into());
    let selected = panel
        .get_results()
        .iter()
        .find(|t| t.kind == "display_brightness")
        .unwrap();
    let choice = super::ToolChoice {
        query: panel.get_tool_query(),
        page: selected.page,
        kind: selected.kind,
        device: selected.device,
    };
    panel.set_tool_choice(choice.clone());
    app.receive(Request::new(Action::Status), Response::new(5, "Offline"));
    assert_eq!(panel.get_results().row_count(), 0);
    assert_eq!(
        panel.get_pages().iter().collect::<Vec<_>>(),
        ["settings", "updates", "about"]
    );
    let offline = panel.get_tools();
    app.receive(Request::new(Action::Status), Response::new(5, "Offline"));
    assert_eq!(panel.get_tools(), offline);
    panel.invoke_locate(choice.kind.clone(), choice.device.clone());
    assert_eq!(panel.get_page(), "all");
    panel.invoke_navigate("updates".into());
    assert_eq!(panel.get_page(), "updates");
    panel.invoke_back();
    assert_eq!(panel.get_tool_query(), "brightness");
    app.receive(Request::new(Action::Status), ready.clone());
    assert_eq!(panel.get_tool_choice(), choice);
    assert!(panel.invoke_find_tool(panel.get_results(), panel.get_tool_query(), choice) >= 0);
    assert!(app.queued.borrow().is_none());
    panel.set_tool_query(Default::default());
    panel.set_tool_choice(Default::default());

    // A temporary switch to local mode removes the catalog, not the route.
    panel.invoke_navigate("profiles".into());
    let mut local = ready.clone();
    local.snapshot.as_mut().unwrap().service = "local".into();
    app.receive(Request::new(Action::Status), local);
    assert!(panel.get_page_unavailable());
    assert_eq!(panel.get_page(), "profiles");
    assert!(panel.get_profile_page().import_token.is_empty());
    app.receive(Request::new(Action::Status), ready.clone());
    assert!(!panel.get_page_unavailable());
    assert_eq!(panel.get_page(), "profiles");
    assert!(!panel.get_profile_page().import_token.is_empty());
    panel.invoke_back();
    assert_eq!(panel.get_page(), "all");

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
    app.receive(Request::new(Action::Status), Response::new(5, "Offline"));
    assert!(!panel.get_online() && panel.get_home_items().row_count() == 0);
    assert_eq!(panel.get_page(), "monitoring");
    app.receive(Request::new(Action::Status), ready.clone());
    assert_eq!(panel.get_page(), "monitoring");
    assert_eq!(panel.get_minutes(), 15);
    assert!(panel.get_home_visible().row_count() > 0);
    panel.invoke_back();
    assert_eq!(panel.get_page(), "all");
    assert!(panel.get_expanded());
    panel.invoke_back();
    assert_eq!(panel.get_page(), "overview");
    assert!(!panel.get_expanded());

    // A nested editor has its own back step and refuses invalid input.
    panel.invoke_navigate("profiles".into());
    let import = panel.get_profile_page().import_token;
    panel.invoke_submit(import.clone());
    assert_eq!(panel.get_editor(), "import");
    assert_eq!(panel.get_panel_height(), 498.);
    let untouched = panel.get_edit_fields();
    assert!(!app.unsaved(panel));
    panel.set_edit_fields(EditFields {
        value: "test".into(),
        ..untouched.clone()
    });
    assert!(app.unsaved(panel));
    app.quick_controls();
    assert_eq!(panel.get_page(), "profiles");
    assert_eq!(panel.get_edit_fields().value, "test");
    panel.set_edit_fields(untouched);
    panel.invoke_back();
    assert!(!app.dialog() && !app.unsaved(panel));
    panel.invoke_submit(import);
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
    assert!(panel.get_cancellable() && panel.get_activity() == Activity::Refresh);
    panel.invoke_back();
    assert!(app.queued.borrow().is_none() && !panel.get_busy());
    assert_eq!(panel.get_edit_fields().value, "[invalid");
    assert_eq!(panel.get_editor(), "import");
    panel.invoke_rescan();
    assert_eq!(app.queued.take(), Some(Request::new(Action::Probe)));
    app.receive(Request::new(Action::Probe), ready.clone());
    assert!(!panel.get_draft_blocked());
    assert_eq!(panel.get_edit_fields().value, "[invalid");
    panel.invoke_back();
    assert!(panel.get_deciding());
    panel.invoke_back();
    assert!(!panel.get_deciding());
    assert_eq!(panel.get_edit_fields().value, "[invalid");
    panel.invoke_back();
    assert!(panel.get_deciding());
    app.hide_panel();
    app.show_panel(false).unwrap();
    assert!(!panel.get_deciding());
    assert_eq!(panel.get_edit_fields().value, "[invalid");
    panel.invoke_back();
    panel.invoke_answer(true);
    assert!(app.queued.borrow().is_none() && !app.unsaved(panel));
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
    options.die = "A".into();
    options.hide_bios = true;
    panel.set_share_options(options);
    panel.invoke_back();
    assert_eq!(panel.get_page(), "share");
    assert!(!panel.get_share_editing());
    app.receive(Request::new(Action::Probe), ready.clone());
    assert_eq!(panel.get_share_options().die, "A");
    assert!(panel.get_share_options().hide_bios);
    app.quick_controls();
    assert_eq!(panel.get_page(), "overview");
    assert!(app.unsaved(panel));
    app.hide_panel();
    app.show_panel(false).unwrap();
    assert_eq!(panel.get_page(), "overview");
    panel.invoke_navigate("share".into());
    assert!(panel.get_share_options().hide_bios);
    assert_eq!(panel.get_share_options().die, "A");
    app.request_restart(panel, super::Decision::Update);
    assert_eq!(panel.get_decision(), super::Decision::Update);
    panel.invoke_back();
    assert_eq!(panel.get_decision(), super::Decision::None);
    assert_eq!(panel.get_share_options().die, "A");
    panel.set_share_options(Default::default());
    panel.invoke_back();
    assert!(!app.unsaved(panel));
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
    assert!(!panel.get_has_preview() && !panel.get_confirmable());
    let receipt = panel.get_last_change();
    assert_eq!(receipt.status, "pending_reboot");
    let gpu = receipt.entries.row_data(0).unwrap();
    assert_eq!(gpu.requested, "discrete");
    assert_eq!(gpu.reported, "hybrid");
    app.hide_panel();
    app.show_panel(false).unwrap();
    assert!(panel.get_showing_result());
    assert_eq!(panel.get_last_change(), receipt);
    app.show_exit_warning(panel, Default::default(), true);
    panel.invoke_back();
    assert!(panel.get_showing_result() && !panel.get_quitting());
    app.receive(Request::new(Action::Status), Response::new(5, "Offline"));
    assert!(panel.get_showing_result());
    panel.invoke_answer(true);
    assert!(!app.dialog() && app.queued.borrow().is_none());
    assert!(panel.get_lock_shortcuts() && !panel.get_lock_navigation());
    app.receive(Request::new(Action::Status), ready.clone());
    assert_eq!(panel.get_last_change(), receipt);
    // The same pending receipt, viewed again after acknowledgement, is
    // ordinary history. Hiding it should release tray actions immediately.
    assert_eq!(panel.get_result_view(), ResultView::Closed);
    panel.set_result_view(ResultView::History);
    assert!(panel.get_lock_navigation());
    app.hide_panel();
    assert!(!panel.get_lock_navigation());
    app.show_panel(false).unwrap();
    assert!(!panel.get_showing_result());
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
    assert_eq!(panel.get_changes().row_data(1).unwrap(), receipt);
    let row = |i| result.entries.row_data(i).unwrap();
    assert_eq!(row(0).reported, "80%");
    assert_eq!(row(0).status, "restored");
    assert_eq!(row(1).error, "Readback mismatch");
    assert!(row(1).reported.is_empty() && row(2).reported.is_empty());
    panel.invoke_back();
    assert!(!app.dialog() && app.queued.borrow().is_none());
    let mut other = ready.clone();
    other.snapshot.as_mut().unwrap().device.model = "Another PC".into();
    panel.invoke_navigate("gpu".into());
    app.receive(Request::new(Action::Status), other);
    assert_eq!(panel.get_page(), "overview");
    assert!(panel.get_last_change().status.is_empty());
    assert_eq!(panel.get_changes().row_count(), 0);
    app.receive(Request::new(Action::Status), ready.clone());
}

fn quick_level_guards(panel: &Flyout, app: &Rc<App>, ready: &Response) {
    let brightness = panel
        .get_data()
        .shortcuts
        .iter()
        .find(|row| row.name == "display_brightness")
        .unwrap();
    let token = brightness
        .choices
        .iter()
        .find(|c| c.label == "40%")
        .unwrap()
        .token;
    let poll = Request::new(Action::Status);

    // A raw channel replacement can look identical on screen. Cancel both
    // keyboard and pointer input before release can bind it to the new owner.
    for dragging in [false, true] {
        let draft = super::LevelChange {
            kind: "display_brightness".into(),
            device: "internal".into(),
            index: 39,
            previous: "75%".into(),
            next: "40%".into(),
            direct: true,
            dragging,
        };
        panel.set_level_draft(draft.clone());
        let mut same = ready.clone();
        let cap = same
            .snapshot
            .as_mut()
            .unwrap()
            .capabilities
            .iter_mut()
            .find(|c| c.kind == "display_brightness")
            .unwrap();
        cap.updated_at += 1;
        app.receive(poll.clone(), same);
        assert_eq!(panel.get_level_draft(), draft);
        let mut other = ready.clone();
        let state = other.snapshot.as_mut().unwrap();
        if dragging {
            state
                .capabilities
                .iter_mut()
                .find(|c| c.kind == "display_brightness")
                .unwrap()
                .id
                .push_str(".replacement");
        } else {
            state.ac_connected = Some(state.ac_connected != Some(true));
        }
        app.receive(poll.clone(), other);
        assert!(panel.get_level_draft().kind.is_empty());
        assert_eq!(panel.get_error(), "level_changed");
        assert!(app.queued.borrow().is_none());
        panel.set_error("".into());
        app.receive(poll.clone(), ready.clone());
    }

    // A poll can fail while still returning a snapshot. Its queued inline
    // preview must not fall through to the ordinary confirmation sheet.
    panel.invoke_adjust(token.clone());
    let mut failed = Response::new(5, "Offline");
    failed.snapshot = ready.snapshot.clone();
    app.receive(poll.clone(), failed);
    assert!(app.queued.borrow().is_none() && !panel.get_busy());
    assert_eq!(panel.get_error(), "Offline");
    panel.set_error("".into());

    panel.invoke_adjust(token.clone());
    app.expire_level_preview();
    assert_eq!(panel.get_error(), "level_preview_expired");
    assert!(app.queued.borrow().is_none() && !panel.get_busy());
    assert!(app.flight.get() == Flight::Poll);
    panel.set_error("".into());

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
    assert!(panel.get_confirmable() && panel.get_has_preview());
    assert!(app.queued.borrow().is_none());
    panel.invoke_answer(false);

    // Hiding the panel invalidates an outstanding inline preview too.
    preview.data[0]
        .as_object_mut()
        .unwrap()
        .remove("override_minutes");
    let epoch = app.panel_epoch.get();
    panel.invoke_adjust(token.clone());
    let late = app.queued.take().unwrap();
    app.flight.set(Flight::Reading);
    app.expire_level_preview();
    assert!(app.flight.get() == Flight::Idle && !panel.get_busy());
    app.complete(epoch, late, preview.clone());
    assert_eq!(panel.get_error(), "level_preview_expired");
    assert!(app.queued.borrow().is_none() && !app.dialog());
    panel.set_error("".into());
    app.flight.set(Flight::Poll);
    let epoch = app.panel_epoch.get();
    panel.invoke_adjust(token.clone());
    let request = app.queued.take().unwrap();
    app.hide_panel();
    app.show_panel(false).unwrap();
    app.receive_for_epoch(epoch, request, preview.clone());
    assert!(!panel.get_busy() && !app.dialog() && app.queued.borrow().is_none());
    assert!(panel.get_undo_change().kind.is_empty());
    app.receive(poll.clone(), ready.clone());

    let mut applied = preview.clone();
    let state = applied.snapshot.as_mut().unwrap();
    state.revision += 1;
    state
        .capabilities
        .iter_mut()
        .find(|c| c.kind == "display_brightness")
        .unwrap()
        .current = json!(40);
    applied.data[0]["status"] = json!("verified");
    applied.data[0]["actual"] = json!(40);

    // The same verified receipt is usable whether the popup closed just
    // before or just after the reply. Reopening never dispatches a write.
    for hide_before_reply in [false, true] {
        let epoch = app.panel_epoch.get();
        panel.invoke_adjust(token.clone());
        app.receive(app.queued.take().unwrap(), preview.clone());
        app.expire_level_preview();
        assert!(app.writing());
        if hide_before_reply {
            app.hide_panel();
            assert!(app.writing() && panel.get_undo_change().kind.is_empty());
        }
        let write = app.queued.take().unwrap();
        assert!(write.confirmed && !write.dry_run);
        app.receive_for_epoch(epoch, write, applied.clone());
        let receipt = panel.get_undo_change();
        assert_eq!(receipt.previous, "75%");
        assert_eq!(receipt.next, "40%");
        if !hide_before_reply {
            app.hide_panel();
        }
        app.show_panel(false).unwrap();
        app.receive(poll.clone(), applied.clone());
        assert!(app.queued.borrow().is_none());
        assert_eq!(panel.get_undo_change(), receipt);

        panel.invoke_adjust(brightness.edit_token.clone());
        assert_eq!(panel.get_editor(), "display_brightness");
        assert!(app.queued.borrow().is_none());
        panel.invoke_answer(false);
        assert!(panel.get_editor().is_empty());
        assert_eq!(panel.get_undo_change(), receipt);

        panel.invoke_rescan();
        let probe = app.queued.take().unwrap();
        assert_eq!(probe, Request::new(Action::Probe));
        app.receive(probe, applied.clone());
        assert_eq!(panel.get_undo_change(), receipt);
        if hide_before_reply {
            panel.invoke_undo_level();
            let undo = app.queued.take().unwrap();
            assert!(undo.dry_run && !undo.confirmed);
            assert!(matches!(undo.action, Action::Set { change } if change.value == 75));
        } else {
            // A fresh external change retires the offer even on a manual scan.
            app.receive(Request::new(Action::Probe), ready.clone());
            panel.invoke_undo_level();
            assert!(app.queued.borrow().is_none());
        }
        assert!(panel.get_undo_change().kind.is_empty());
        app.receive(poll.clone(), ready.clone());
    }
}

fn tuning(panel: &Flyout, app: &Rc<App>, ready: &Response) {
    let key = |key: &str| panel.global::<super::Words>().invoke_title(key.into());
    let light = panel
        .get_data()
        .shortcuts
        .iter()
        .find(|r| r.name == "keyboard_backlight")
        .unwrap();
    panel.invoke_submit(light.choices.row_data(0).unwrap().token);
    let mut preview = ready.clone();
    preview.data = json!([{
        "kind":"keyboard_backlight","device":"keyboard","previous":2,"desired":0,"status":"preview"
    }]);
    app.receive(app.queued.take().unwrap(), preview);
    let levels = panel.get_levels();
    assert_eq!(levels.previous, key("backlight_mid"));
    assert!(levels.labels.iter().eq([
        key("off"),
        key("backlight_low"),
        key("backlight_mid"),
        key("backlight_high")
    ]));
    panel.invoke_tune(2, true);
    assert!(!app.recheck.running() && !panel.get_confirmable());
    panel.invoke_tune(3, true);
    app.recheck.stop();
    app.recheck_level();
    let next = app.queued.take().unwrap();
    assert!(next.dry_run && matches!(next.action, Action::Set { change } if change.value == 3));
    panel.invoke_back();
    assert!(!app.dialog());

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
    // The display can reach the requested brightness while the preview
    // is in flight. Keep the picker usable without offering a no-op write.
    let mut same = request.clone();
    let Action::Set { change } = &mut same.action else {
        unreachable!()
    };
    change.value = json!(75);
    let mut updated = reply.clone();
    updated.data[0]["desired"] = json!(75);
    app.receive(same, updated);
    assert_eq!(panel.get_levels().current, 74);
    assert!(!panel.get_confirmable());
    panel.invoke_answer(true);
    assert!(app.queued.borrow().is_none());
    panel.invoke_tune(39, true);
    assert!(app.recheck.running());
    panel.invoke_answer(false);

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
    assert_eq!(panel.get_plan().override_minutes, "15");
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
    // A second activation from the native submenu may target another
    // device on the same page. Back must restore the first selection.
    panel.invoke_locate("battery_charge_threshold".into(), "BAT0".into());
    assert_eq!(panel.get_target().device, "BAT0");
    assert!(
        panel
            .get_selected_rows()
            .row_data(0)
            .unwrap()
            .detail
            .contains("BAT0")
    );
    panel.invoke_back();
    check();
    panel.invoke_navigate("all".into());
    panel.set_tool_query("BAT0".into());
    let chosen = panel
        .get_results()
        .iter()
        .find(|r| r.kind == "battery_charge_threshold")
        .unwrap();
    panel.set_tool_choice(super::ToolChoice {
        query: panel.get_tool_query(),
        page: chosen.page,
        kind: chosen.kind.clone(),
        device: chosen.device.clone(),
    });
    panel.invoke_locate(chosen.kind, chosen.device);
    assert_eq!(panel.get_target().device, "BAT0");
    panel.invoke_navigate("all".into());
    assert!(panel.get_tool_query().is_empty());
    panel.set_tool_query("Display".into());
    panel.invoke_back();
    assert_eq!(panel.get_target().device, "BAT0");
    panel.invoke_back();
    assert_eq!(panel.get_page(), "all");
    assert_eq!(panel.get_tool_query(), "BAT0");
    assert_eq!(panel.get_tool_choice().device, "BAT0");
    panel.invoke_back();
    check();
    assert!(app.queued.borrow().is_none());
    let s = reply.snapshot.as_mut().unwrap();
    s.capabilities.reverse();
    s.batteries[1].full_wh = None;
    s.batteries[1].remaining_wh = Some(0.);
    s.batteries[1].status = "Discharging".into();
    s.batteries[1].power_watts = Some(-8.5);
    s.batteries[1].cycles = Some(0);
    app.receive(Request::new(Action::Status), reply.clone());
    assert_eq!(panel.get_data().battery, "80% / 20%");
    let second = panel.get_packs().row_data(1).unwrap();
    assert_eq!(second.power, "8.5 W");
    assert_eq!(second.stored, "0 Wh");
    assert_eq!(second.cycles, "0");
    assert!(second.full.is_empty());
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

    let s = reply.snapshot.as_mut().unwrap();
    fixture::temporary_charge(s);
    let deadline = view::local_time(s.timestamp + 90 * 60_000).unwrap();
    app.receive(Request::new(Action::Status), reply.clone());
    panel.invoke_locate("battery_charge_threshold".into(), "BAT0".into());
    let first = || panel.get_rows().row_data(0).unwrap();
    assert_eq!(first().name, "battery_full");
    assert!(first().detail.contains("40 – 80%"));
    assert!(
        first()
            .detail
            .contains(&deadline.format("%H:%M").to_string())
    );
    let key = |key: &str| panel.global::<super::Words>().invoke_title(key.into());
    reply.snapshot.as_mut().unwrap().timestamp += 90 * 60_000;
    app.receive(Request::new(Action::Status), reply.clone());
    assert!(first().detail.contains(key("charge_due").as_str()));
    let restore = reply
        .snapshot
        .as_mut()
        .unwrap()
        .capabilities
        .iter_mut()
        .find_map(|cap| cap.charge_restore.as_mut())
        .unwrap();
    restore.deadline_ms = None;
    app.receive(Request::new(Action::Status), reply);
    assert!(first().detail.contains(key("charge_stopped").as_str()));
    assert!(app.queued.borrow().is_none());
    panel.invoke_back();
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
    panel.invoke_finish_edit();
    assert_eq!(panel.get_validation_error(), "threshold_unchanged");
    assert!(app.queued.borrow().is_none());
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
    // A failed preview blocks the draft only for the duration of the outage.
    app.receive_for_epoch(
        app.panel_epoch.get(),
        request.clone(),
        Response::new(5, "Offline"),
    );
    assert!(panel.get_draft_blocked());
    assert_eq!(panel.get_connection_error(), "Offline");
    assert!(panel.get_validation_error().is_empty() && panel.get_error().is_empty());
    app.receive(Request::new(Action::Status), ready.clone());
    assert!(!panel.get_draft_blocked() && panel.get_connection_error().is_empty());
    assert_eq!(panel.get_edit_fields(), fields);
    assert!(app.queued.borrow().is_none() && app.pending.borrow().is_none());
    panel.invoke_finish_edit();
    assert_eq!(app.queued.take(), Some(request.clone()));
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
    assert_eq!(panel.get_plan().override_minutes, "15");
    let entry = panel.get_plan().entries.row_data(0).unwrap();
    assert_eq!(entry.previous, "40 – 80%");
    assert_eq!(entry.requested, "85 – 90%");
    // A write timeout still needs a receipt if the panel was hidden and
    // the connection recovered before the user reopened it.
    panel.invoke_answer(true);
    let write = app.queued.take().unwrap();
    let epoch = app.panel_epoch.get();
    app.hide_panel();
    app.receive_for_epoch(epoch, write, Response::new(9, "Request timed out"));
    app.receive(Request::new(Action::Status), ready.clone());
    app.show_panel(false).unwrap();
    assert!(panel.get_showing_result());
    assert_eq!(panel.get_last_change().message, "Request timed out");
    panel.invoke_back();
    assert_eq!(panel.get_edit_fields(), fields);
    assert!(panel.get_validation_error().is_empty() && panel.get_error().is_empty());
    panel.invoke_finish_edit();
    assert_eq!(app.queued.take(), Some(request.clone()));
    app.receive(request.clone(), ready.clone());
    let mut local = ready.clone();
    local.snapshot.as_mut().unwrap().service = "local".into();
    app.receive(Request::new(Action::Status), local);
    assert!(panel.get_draft_blocked() && !panel.get_confirmable());
    assert!(!panel.get_has_preview() && app.pending.borrow().is_none());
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
    assert!(!panel.get_confirmable() && !panel.get_has_preview());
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
    panel.invoke_back();
    assert_eq!(panel.get_decision(), super::Decision::Discard);
    panel.invoke_answer(false);
    assert_eq!(panel.get_edit_fields(), fields);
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
    panel.invoke_submit(button("disable").unwrap().token);
    let toggle = app.queued.take().unwrap();
    assert!(toggle.dry_run && !toggle.confirmed && panel.get_editor().is_empty());
    let mut disabled = rule.clone();
    disabled.disabled = true;
    assert_eq!(
        toggle.action,
        Action::RuleSave {
            previous: Some("Travel".into()),
            revision: 14,
            rule: disabled.clone(),
        }
    );
    let mut reply = ready.clone();
    reply.data = json!({"command":"edit_rule","rule":disabled,"changes":[]});
    app.receive(toggle, reply);
    assert!(panel.get_confirmable() && panel.get_preview().contains("Travel"));
    panel.invoke_back();
    assert!(!app.dialog() && app.pending.borrow().is_none() && app.queued.borrow().is_none());
    panel.invoke_submit(button("edit_rule").unwrap().token);
    assert_eq!(panel.get_edit_fields(), fields);
    let mut changed = fields.clone();
    changed.cooldown = "30.0".into();
    panel.set_edit_fields(changed.clone());
    assert_eq!(
        panel.invoke_check_rule(changed.clone()),
        "Rule is unchanged"
    );
    assert!(!app.edited(panel));
    panel.invoke_finish_edit();
    assert!(app.queued.borrow().is_none());
    changed.cooldown = "31".into();
    panel.set_edit_fields(changed.clone());
    assert!(panel.invoke_check_rule(changed.clone()).is_empty());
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
    assert!(panel.get_error().is_empty());
    assert_eq!(panel.get_edit_fields(), changed);
    let status = &mut ready.snapshot.as_mut().unwrap().automation;
    status.config_revision += 1;
    status.enabled = true;
    status.paused = true;
    app.receive(Request::new(Action::Status), ready.clone());
    assert_eq!(panel.get_validation_error(), "Authorization required");
    panel.invoke_finish_edit();
    assert!(!panel.get_validation_error().is_empty() && app.queued.borrow().is_none());
    panel.invoke_back();
    assert_eq!(panel.get_decision(), super::Decision::Discard);
    panel.invoke_answer(true);
    assert!(button("disable").is_some() && button("resume").is_some());
    assert!(panel.get_validation_error().is_empty() && panel.get_error().is_empty());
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

fn profile_review(panel: &Flyout, app: &Rc<App>, mut reply: Response) {
    let mut request = Request::new(Action::ProfileApply {
        name: "silent".into(),
    });
    request.dry_run = true;
    reply.data = json!([
        {"kind":"performance_profile","device":"system","previous":"balanced","desired":"quiet",
         "status":"preview","override_minutes":15},
        {"kind":"display_refresh_rate","device":"internal","previous":240,"desired":60,"status":"preview"}
    ]);
    app.receive(request.clone(), reply.clone());
    assert!(panel.get_confirmable() && panel.get_has_preview());
    let plan = panel.get_plan();
    let title = panel.global::<super::Words>().invoke_title("silent".into());
    assert_eq!(plan.profile, title);
    assert_eq!(plan.override_minutes, "15");
    assert_eq!(plan.entries.row_count(), 2);
    assert_eq!(plan.entries.row_data(1).unwrap().requested, "60 Hz");
    panel.invoke_answer(false);
    panel.invoke_answer(true);
    assert!(!panel.get_has_preview() && app.pending.borrow().is_none());
    assert!(app.queued.borrow().is_none());

    let mut duplicate = reply.clone();
    duplicate.data[1] = duplicate.data[0].clone();
    app.receive(request.clone(), duplicate);
    assert!(!panel.get_confirmable() && panel.get_plan().entries.row_count() == 0);
    panel.invoke_answer(true);
    assert!(app.queued.borrow().is_none());
    panel.invoke_answer(false);

    let revision = reply.snapshot.as_ref().unwrap().revision;
    app.receive(request.clone(), reply);
    panel.invoke_answer(true);
    let write = app.queued.take().unwrap();
    assert_eq!(write.action, request.action);
    assert_eq!(write.expected_revision, Some(revision));
    assert!(write.confirmed && !write.dry_run && !panel.get_has_preview());
    app.flight.set(Flight::Poll);
    panel.set_activity(Activity::Idle);
}

fn profiles(panel: &Flyout, app: &Rc<App>, mut ready: Response) {
    ready.snapshot.as_mut().unwrap().automation.config_revision = 12;
    app.receive(Request::new(Action::Status), ready.clone());
    panel.invoke_navigate("profiles".into());
    panel.invoke_submit(panel.get_profile_page().capture_token);
    assert_eq!(panel.get_editor(), "profile");
    let fields = panel.get_profile_fields();
    assert!(fields.row_count() >= 3);
    assert!(!app.unsaved(panel));
    let selection = panel.global::<super::ProfileSelection>();
    selection.invoke_clear(fields.clone());
    assert!(app.unsaved(panel) && fields.iter().all(|field| field.selected == 0));
    selection.invoke_reset(fields.clone());
    assert!(!app.unsaved(panel) && app.queued.borrow().is_none());
    let original = fields.row_data(0).unwrap();
    let mut omitted = original.clone();
    omitted.selected = 0;
    fields.set_row_data(0, omitted);
    assert!(app.unsaved(panel));
    fields.set_row_data(0, original);
    assert!(!app.unsaved(panel));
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
    panel.invoke_finish_edit();
    assert_eq!(panel.get_validation_error(), "Profile is unchanged");
    assert!(app.queued.borrow().is_none());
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
    app.receive(poll.clone(), local.clone());
    let tray = panel.get_tray();
    panel.set_tray(true);
    panel.invoke_navigate("profiles".into());
    app.flight.set(Flight::Writing);
    app.focus_changed(false);
    panel.set_service_error("service_permission".into());
    app.flight.set(Flight::Idle);
    app.schedule();
    assert!(app.panel_visible() && panel.get_page_unavailable());
    assert_eq!(panel.get_active_error(), "service_permission");
    app.flight.set(Flight::Poll);
    panel.invoke_back();
    panel.set_tray(tray);
    panel.set_error("settings_write_error".into());
    app.receive(poll.clone(), local.clone());
    assert_eq!(panel.get_service_error(), "service_permission");
    // Keep the same machine identity while switching from local mode to
    // the service. A simulated device is a separate machine.
    let mut recovered = local.clone();
    recovered.snapshot.as_mut().unwrap().service = "ready".into();
    app.receive(poll.clone(), recovered);
    assert!(panel.get_service_error().is_empty());
    assert_eq!(panel.get_error(), "settings_write_error");
    panel.set_error("".into());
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

fn panel_lifecycle(panel: &Flyout, app: &Rc<App>, ready: &Response) {
    let tray = panel.get_tray();
    panel.set_tray(true);
    panel.invoke_navigate("updates".into());
    panel.set_proxy_draft("http://example.org:8080".into());
    panel.window().set_minimized(true);
    app.focus_changed(false);
    assert!(!app.panel_visible() && panel.window().is_visible());
    app.receive(Request::new(Action::Status), Response::new(5, "Offline"));
    app.receive(Request::new(Action::Probe), ready.clone());
    assert!(!panel.get_online() && panel.get_message().is_empty());
    app.show_panel(true).unwrap();
    assert!(app.panel_visible() && panel.get_online());
    assert_eq!(panel.get_message(), "OK");
    assert_eq!(panel.get_page(), "updates");
    assert_eq!(panel.get_proxy_draft(), "http://example.org:8080");
    panel.set_proxy_draft(panel.get_http_proxy());
    panel.invoke_back();

    // A native prompt can temporarily take focus and then return it.
    app.flight.set(Flight::Authorizing);
    app.focus_changed(false);
    app.focus_changed(true);
    app.flight.set(Flight::Idle);
    app.schedule();
    assert!(app.panel_visible());

    // Dismiss a completed background write only if the user stayed away.
    app.flight.set(Flight::Writing);
    app.focus_changed(false);
    assert!(app.panel_visible());
    app.flight.set(Flight::Idle);
    app.notify_success(panel, "verified");
    app.schedule();
    assert!(!panel.window().is_visible());
    app.flight.set(Flight::Poll);
    app.show_panel(true).unwrap();
    assert_eq!(panel.get_message(), "verified");

    app.flight.set(Flight::Writing);
    app.focus_changed(false);
    panel.set_result_view(ResultView::Attention);
    app.flight.set(Flight::Idle);
    app.schedule();
    assert!(app.panel_visible() && panel.get_showing_result());
    panel.set_result_view(ResultView::Closed);
    app.flight.set(Flight::Poll);
    panel.set_tray(tray);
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
    // If Retry was queued behind an in-flight status poll, a second
    // timeout must still leave the explicit request for complete() to run.
    panel.invoke_rescan();
    app.receive(Request::new(Action::Status), Response::new(5, "Offline"));
    let retry = app.queued.take().unwrap();
    assert_eq!(retry, Request::new(Action::Probe));
    app.receive(retry, ready.clone());
    assert!(panel.get_connection_error().is_empty());
    assert_eq!(panel.get_error(), "Hardware access denied");
    panel.set_error("".into());
    panel_lifecycle(panel, app, &ready);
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
    super::updates::check_update_navigation(panel, app);
    results(panel, app, &ready);
    quick_level_guards(panel, app, &ready);
    tuning(panel, app, &ready);
    battery_navigation(panel, app, ready.clone());
    thresholds(panel, app, ready.clone());
    automation(panel, app, ready.clone());
    profile_review(panel, app, ready.clone());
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
    app.receive(query, processes.clone());
    assert!(panel.get_inspecting() && !panel.get_has_preview());
    let adapter = panel.get_gpu_clients().adapters.row_data(0).unwrap();
    let client = adapter.rows.row_data(0).unwrap();
    assert_eq!(client.name, "example");
    assert_eq!(client.pid, "123");
    assert!(!panel.get_confirmable() && app.pending.borrow().is_none());
    assert!(panel.get_message().is_empty());
    assert_eq!(panel.get_panel_height(), 498.);
    app.receive(Request::new(Action::Status), ready.clone());
    assert!(app.queued.borrow().is_none());
    panel.invoke_processes();
    let refresh = app.queued.take().unwrap();
    assert_eq!(refresh, Request::new(Action::GpuProcesses));
    app.receive(refresh, Response::new(4, "Authorization required"));
    let failed = panel.get_gpu_clients();
    assert!(failed.open && failed.adapters.row_count() == 0);
    assert_eq!(failed.error, "Authorization required");
    panel.invoke_processes();
    let mut empty = Response::new(0, "OK");
    empty.data = json!([]);
    app.receive(app.queued.take().unwrap(), empty);
    let free = panel.get_gpu_clients();
    assert!(free.open && free.error.is_empty() && free.adapters.row_count() == 0);
    panel.invoke_back();
    assert!(!app.dialog() && app.pending.borrow().is_none() && app.queued.borrow().is_none());
    assert_eq!(panel.get_page(), "gpu");
    panel.invoke_processes();
    app.receive(app.queued.take().unwrap(), processes.clone());
    let epoch = app.panel_epoch.get();
    panel.invoke_processes();
    let delayed = app.queued.take().unwrap();
    app.hide_panel();
    assert_eq!(panel.get_gpu_clients().adapters.row_count(), 0);
    app.receive_for_epoch(epoch, delayed, processes);
    app.show_panel(false).unwrap();
    assert!(!panel.get_inspecting() && panel.get_gpu_clients().adapters.row_count() == 0);
    panel.invoke_navigate("gpu".into());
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

    // Viewing a blocker is opt-in. It must retire the rejected request,
    // including after a busy GPU is only discovered during the write.
    let mut blocked = Response::new(
        6,
        "A process is using the discrete GPU. Close GPU applications and try again",
    );
    blocked.snapshot.clone_from(&ready.snapshot);
    for confirmed in [false, true] {
        let mut request = submit();
        if confirmed {
            app.receive(request, preview.clone());
            panel.invoke_answer(true);
            request = app.queued.take().unwrap();
            assert!(request.confirmed && !request.dry_run);
        }
        app.receive(request, blocked.clone());
        assert_eq!(panel.get_showing_result(), confirmed);
        assert!(panel.get_inspect_blocker() && !panel.get_confirmable());
        assert!(app.queued.borrow().is_none());
        panel.invoke_processes();
        assert!(!app.dialog() && app.pending.borrow().is_none());
        let query = app.queued.take().unwrap();
        assert_eq!(query, Request::new(Action::GpuProcesses));
        app.receive(query, Response::new(0, "OK"));
        assert!(!panel.get_inspect_blocker());
        panel.invoke_back();
    }

    // Retiring a dispatched read must not release the next operation's
    // lock, present a stale preview or dispatch another queued request.
    let epoch = app.panel_epoch.get();
    let delayed = submit();
    app.flight.set(Flight::Reading);
    assert!(panel.get_cancellable() && panel.get_activity() == Activity::Preview);
    let job = app.runtime.spawn(std::future::pending::<()>());
    app.read_abort.set(Some(job.abort_handle()));
    let page = panel.get_page();
    panel.invoke_back();
    assert!(app.flight.get() == Flight::Idle && !panel.get_busy());
    assert_eq!(panel.get_page(), page);
    assert!(app.read_abort.take().is_none());
    app.flight.set(Flight::Poll);
    panel.invoke_rescan();
    app.complete(epoch, delayed, preview.clone());
    assert!(app.flight.get() == Flight::Poll && !app.dialog());
    assert!(panel.get_activity() == Activity::Refresh);
    assert_eq!(*app.queued.borrow(), Some(Request::new(Action::Probe)));
    panel.invoke_back();
    assert!(!panel.get_busy() && app.queued.borrow().is_none());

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
    assert!(panel.window().is_visible() && !panel.get_has_preview());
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
    assert!(panel.get_has_preview() && app.queued.borrow().is_none());
    app.hide_panel();
    assert!(app.pending.borrow().is_none() && !panel.get_has_preview());

    // A confirmed write still needs its result even if the popup closes.
    app.show_panel(false).unwrap();
    panel.invoke_navigate("gpu".into());
    let epoch = app.panel_epoch.get();
    let request = submit();
    app.receive(request.clone(), preview);
    panel.invoke_answer(true);
    assert!(panel.get_activity() == Activity::Apply && !panel.get_cancellable());
    panel.invoke_answer(false);
    assert!(app.writing() && panel.get_busy());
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
    assert_eq!(row.level, 37.);
    assert!(row.values.iter().eq([20., 41., 88.]));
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
    assert_eq!(updated.level, 88.);
    assert!(updated.values == row.values);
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
    assert_eq!(ui.get_home_visible().row_count(), 0);
    fixture::thinkpad(&mut state);
    view::render_flyout(ui, &state);
    let data = ui.get_data();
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
    let effects = board
        .shortcuts
        .iter()
        .find(|r| r.name == "rgb_effect")
        .unwrap();
    assert_eq!(effects.choices.row_count(), 6);
    assert!(effects.choices.iter().all(|choice| !choice.selected));
    assert!(
        board
            .shortcuts
            .iter()
            .any(|r| r.detail == "aio-pump" && r.status == "read_only")
    );
    check_targets(ui, &state);
}
