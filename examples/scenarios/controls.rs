use super::TestResult;
use crate::*;

pub(super) fn monitoring_follows_sensor_identity(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    use std::{cell::RefCell, rc::Rc};
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 422), 1.)?;
    ui.set_available_height(422.);
    let (mut snap, mut history) = fixture::sample()?;
    for i in 0..8 {
        let mut fan = snap.sensors[0].clone();
        fan.id = format!("channel-{i}");
        fan.name = format!("Core {i}");
        snap.sensors.push(fan);
    }
    history.push(&snap);
    let selections = Rc::new(RefCell::new(Vec::new()));
    let log = selections.clone();
    ui.on_select(move |id| log.borrow_mut().push(id.to_string()));
    let weak = ui.as_weak();
    ui.on_range(move |period| weak.unwrap().set_minutes(period));
    let find = |id| runtime.find_by_id(window, id);
    view::render(&ui, &snap, "monitoring", &history, 1);
    runtime.render(window)?;
    runtime.click(&find("trend-range-1")?)?;
    runtime.press_key(window, Key::End)?;
    runtime.render(window)?;
    assert_eq!(ui.get_minutes(), 1);
    runtime.press_key(window, Key::Return)?;
    assert_eq!(ui.get_minutes(), 60);
    runtime.press_key(window, Key::Tab)?;
    runtime.render(window)?;
    runtime.press_key(window, Key::End)?;
    runtime.render(window)?;
    assert!(ui.get_scroll_offset() > 0.);
    assert!(find("sensor-9")?.is_visible());
    runtime.press_key(window, Key::UpArrow)?;
    runtime.render(window)?;
    assert!(selections.borrow().is_empty());
    snap.sensors.reverse();
    view::render(&ui, &snap, "monitoring", &history, 60);
    runtime.render(window)?;
    runtime.press_key(window, Key::Space)?;
    runtime.render(window)?;
    assert_eq!(selections.take(), ["channel-6"]);
    assert_eq!(ui.get_scroll_offset(), 0.);
    // Focus has followed the chart back to the selected range.
    runtime.press_key(window, Key::LeftArrow)?;
    runtime.render(window)?;
    runtime.press_key(window, Key::Return)?;
    assert_eq!(ui.get_minutes(), 15);
    assert!(selections.borrow().is_empty());
    Ok(())
}

pub(super) fn graphics_blockers(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    use std::{cell::Cell, rc::Rc};

    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 360), 1.)?;
    ui.set_available_height(360.);
    let (mut state, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut state, &mut history, false);
    state.capabilities.push(core::Capability {
        kind: "gpu_policy".into(),
        current: "auto".into(),
        status: core::Status::ReadOnly,
        ..Default::default()
    });
    view::render(&ui, &state, "gpu", &history, 1);
    runtime.render(window)?;
    assert!(runtime.find_by_id(window, "gpu-active-mode").is_ok());
    let reads = Rc::new(Cell::new(0));
    let counter = reads.clone();
    ui.on_processes(move || counter.set(counter.get() + 1));
    ui.on_answer(|_| panic!("Inspecting GPU use must not confirm a switch"));
    ui.set_error(GPU_IN_USE.into());
    ui.set_preview(ui.global::<Words>().invoke_title(ui.get_error()));
    assert!(ui.get_inspect_blocker());
    runtime.render(window)?;
    runtime.click(&runtime.find_by_id(window, "review-confirm")?)?;
    assert_eq!(reads.get(), 1);
    ui.set_preview("".into());
    ui.set_error("".into());
    receipt::record(
        &ui,
        ChangeReport {
            message: GPU_IN_USE.into(),
            status: "failed".into(),
            ..Default::default()
        },
    );
    ui.set_result_view(ResultView::History);
    runtime.render(window)?;
    runtime.press_key(window, Key::Tab)?;
    runtime.press_key(window, Key::Return)?;
    assert_eq!(reads.get(), 2);
    ui.set_can_inspect(false);
    assert!(!ui.get_inspect_blocker());
    ui.set_result_view(ResultView::Closed);
    ui.set_can_inspect(true);
    ui.set_gpu_clients(gpu_processes(&state));
    runtime.render(window)?;
    assert!(ui.get_modal() && !ui.get_confirmable() && !ui.get_has_preview());
    assert_eq!(
        ui.get_gpu_clients().adapters.row_data(0).unwrap().title,
        "Simulated GPU"
    );
    // The sheet covers the normal pin button. Users can still keep the
    // panel open while switching to a different application.
    assert!(!ui.get_pinned());
    runtime.press_key(window, Key::Tab)?;
    runtime.press_key(window, Key::Tab)?;
    runtime.press_key(window, Key::Return)?;
    assert!(ui.get_pinned());
    runtime.press_key(window, Key::Tab)?;
    runtime.shortcut(window, &[Key::Shift], Key::Tab)?;
    runtime.press_key(window, Key::Space)?;
    assert!(!ui.get_pinned());
    runtime.press_key(window, Key::F5)?;
    assert_eq!(reads.get(), 3);
    ui.set_activity(Activity::Read);
    runtime.press_key(window, Key::F5)?;
    assert_eq!(reads.get(), 3);
    ui.set_activity(Activity::Idle);
    // Scroll a full client list to the last PID without moving the actions.
    let mut reply = core::Response::new(0, "OK");
    reply.data = (1..=32)
        .map(|pid| serde_json::json!({"device":"gpu","pid":pid,"name":"Video Editor.exe"}))
        .collect();
    ui.set_gpu_clients(processes::report(Some(&state), &reply));
    runtime.render(window)?;
    let button_y = runtime.find_by_id(window, "process-refresh")?.bounds().y;
    runtime.press_key(window, Key::End)?;
    runtime.render(window)?;
    let last = runtime.find_by_id(window, "process-name-0-31")?.bounds();
    assert!(last.y > 0. && last.y + last.height <= button_y);
    assert_eq!(
        runtime.find_by_id(window, "process-refresh")?.bounds().y,
        button_y
    );
    runtime.click(&runtime.find_by_id(window, "process-refresh")?)?;
    assert_eq!(reads.get(), 4);
    ui.set_activity(Activity::Read);
    runtime.render(window)?;
    let find = |id| runtime.find_by_id(window, id);
    assert!(!find("process-refresh")?.is_enabled());
    assert!(find("process-guidance")?.is_visible());
    ui.set_activity(Activity::Idle);
    ui.set_gpu_clients(processes::report(Some(&state), &reply));
    runtime.render(window)?;
    assert!((find("process-name-0-31")?.bounds().y - last.y).abs() < 1.);

    // A shorter list must not leave the user looking at an empty viewport.
    runtime.press_key(window, Key::F5)?;
    assert_eq!(reads.get(), 5);
    reply.data = serde_json::json!([{"device":"igpu","pid":8,"integrated":true}]);
    ui.set_gpu_clients(processes::report(Some(&state), &reply));
    runtime.render(window)?;
    assert!(ui.get_gpu_clients().integrated_only);
    assert!(find("process-name-0-0")?.is_visible());
    ui.on_answer(|yes| assert!(!yes));
    runtime.click(&runtime.find_by_id(window, "process-close")?)?;
    Ok(())
}

pub(super) fn rog_commands_explain_their_constraints(runtime: &SnapshotRuntime) -> TestResult {
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut state, history) = fixture::sample()?;
    fixture::add_graphics(&mut state);
    fixture::rog_compatibility(&mut state);
    let thermal = state
        .capabilities
        .iter()
        .position(|c| c.kind == "thermal_profile")
        .unwrap();
    let render = |state: &core::Snapshot, page| {
        view::render(&ui, state, page, &history, 1);
        runtime.render(window).map(|_| ())
    };
    let find = |id| runtime.find_by_id(window, id);
    let label = |key: &str| ui.global::<Words>().invoke_title(key.into());
    state.ac_connected = Some(false);
    state.capabilities[thermal].choices.truncate(2);
    render(&state, "overview")?;
    let balanced = find("quick-thermal_profile-1")?.bounds();
    assert!(!find("quick-thermal_profile-2")?.is_enabled());
    render(&state, "performance")?;
    let entry = ui
        .get_rows()
        .iter()
        .find(|r| r.name == "thermal_profile")
        .unwrap();
    assert_eq!(entry.status, "compatibility");
    assert!(entry.detail.contains(label("turbo_ac").as_str()));
    assert!(
        entry
            .detail
            .contains(label(core::safety::ROG_UNCONFIRMED).as_str())
    );
    assert!(!find("setting-thermal_profile-2")?.is_enabled());
    state.ac_connected = Some(true);
    state.capabilities[thermal].choices.push("turbo".into());
    render(&state, "overview")?;
    assert!(find("quick-thermal_profile-2")?.is_enabled());
    assert_eq!(find("quick-thermal_profile-1")?.bounds().x, balanced.x);
    render(&state, "light")?;
    let palette = ui.get_lights().row_data(0).unwrap();
    assert!(palette.data.detail.is_empty() && palette.data.status.is_empty());
    assert!(find("setting-rgb_color-keyboard-0")?.is_enabled());
    fixture::rog_backlight(&mut state);
    render(&state, "light")?;
    assert_eq!(ui.get_lights().row_count(), 0);
    assert_eq!(ui.get_rows().row_count(), 1);
    let backlight = ui.get_rows().row_data(0).unwrap();
    assert_eq!(backlight.name, "keyboard_backlight");
    assert!(backlight.detail.is_empty() && backlight.status.is_empty());
    assert_eq!(backlight.choices.row_count(), 4);
    assert!(backlight.choices.iter().all(|choice| !choice.selected));
    assert!(find("setting-rgb_color-keyboard-0").is_err());
    render(&state, "overview")?;
    assert!(
        ui.get_data()
            .shortcuts
            .iter()
            .all(|row| !row.name.starts_with("rgb_"))
    );
    render(&state, "all")?;
    assert!(
        ui.get_tools()
            .iter()
            .all(|tool| !tool.kind.starts_with("rgb_"))
    );
    assert!(
        ui.get_tools()
            .iter()
            .any(|tool| tool.kind == "keyboard_backlight" && tool.detail.is_empty())
    );
    Ok(())
}

pub(super) fn custom_colors_require_a_preview(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut state, history) = fixture::sample()?;
    fixture::strix(&mut state);
    view::render(&ui, &state, "light", &history, 1);
    runtime.render(window)?;
    let submitted = Rc::new(RefCell::new(Vec::new()));
    let log = submitted.clone();
    ui.on_submit(move |token| {
        let core::Action::Set { change } = serde_json::from_str(&token).unwrap() else {
            panic!("Expected a color setting")
        };
        assert_eq!(change.kind, "rgb_color");
        assert_eq!(change.device.as_deref(), Some("motherboard"));
        log.borrow_mut().push(change.value);
    });
    let active = runtime.find_by_id(window, "setting-rgb_color-motherboard-0")?;
    assert!(active.is_enabled());
    runtime.click(&active)?;
    runtime.press_key(window, Key::RightArrow)?;
    runtime.render(window)?;
    assert!(submitted.borrow().is_empty());
    runtime.press_key(window, Key::Space)?;
    assert_eq!(submitted.take(), [serde_json::json!("#E5B567")]);
    runtime.press_key(window, Key::End)?;
    runtime.render(window)?;
    assert!(submitted.borrow().is_empty());
    runtime.press_key(window, Key::Return)?;
    assert_eq!(submitted.take(), [serde_json::Value::Null]);
    let draft = open_color_editor(&ui, &state)?;
    let requests = Rc::new(Cell::new(0));
    let count = requests.clone();
    ui.on_finish_edit(move || count.set(count.get() + 1));
    ui.on_submit(|_| panic!("Color edits must stay local until preview"));
    runtime.render(window)?;
    let find = |id| runtime.find_by_id(window, id);
    assert_eq!(ui.get_edit_fields().value, "#66C8BA");
    assert!(!find("editor-preview")?.is_enabled());
    for (id, key, expected) in [
        ("rgb-R", Key::Home, "#00C8BA"),
        ("rgb-G", Key::End, "#00FFBA"),
        ("rgb-B", Key::Home, "#00FF00"),
    ] {
        runtime.click(&find(id)?)?;
        runtime.press_key(window, key)?;
        assert_eq!(ui.get_edit_fields().value, expected);
    }
    assert_eq!(requests.get(), 0);
    runtime.press_key(window, Key::Return)?;
    assert_eq!(requests.get(), 1);
    assert!(matches!(draft.action(&ui.get_edit_fields(), &state)?,
        core::Action::Set { change } if change.value == "#00FF00"));
    ui.set_preview("Static".into());
    runtime.render(window)?;
    ui.set_preview("".into());
    runtime.render(window)?;
    assert_eq!(ui.get_edit_fields().value, "#00FF00");

    // A stored Static color remains actionable while another effect is active.
    let index = state
        .capabilities
        .iter()
        .position(|c| c.kind == "rgb_color")
        .unwrap();
    state.capabilities[index].condition = "Stored Static color, currently inactive".into();
    view::render(&ui, &state, "light", &history, 1);
    open_color_editor(&ui, &state)?;
    runtime.render(window)?;
    assert_eq!(ui.get_edit_fields().value, "#66C8BA");
    assert!(find("editor-preview")?.is_enabled());

    // Write-only keyboards do not report a color. Never preselect black.
    ui.set_editor("".into());
    runtime.render(window)?;
    state.simulated = false;
    state.capabilities[index] = core::Capability {
        id: "asus.rgb_color".into(),
        kind: "rgb_color".into(),
        device: "keyboard".into(),
        controller: "asus-sci".into(),
        source: "HID".into(),
        persistence: "command".into(),
        status: core::Status::Available,
        writable: true,
        verified: true,
        ..Default::default()
    };
    view::render(&ui, &state, "light", &history, 1);
    let draft = open_color_editor(&ui, &state)?;
    runtime.render(window)?;
    assert!(ui.get_edit_fields().value.is_empty());
    assert!(!find("editor-preview")?.is_enabled());
    runtime.type_text(window, "#ff00")?;
    assert!(!find("editor-preview")?.is_enabled());
    assert!(draft.action(&ui.get_edit_fields(), &state).is_err());
    ui.on_back(|| panic!("Cancelling a channel drag must keep the color editor open"));
    runtime.render(window)?;
    let green = find("rgb-G")?;
    runtime.press(&green)?;
    assert_ne!(ui.get_edit_fields().value, "#ff00");
    runtime.press_key(window, Key::Escape)?;
    runtime.release(&green)?;
    runtime.render(window)?;
    assert_eq!(ui.get_edit_fields().value, "#ff00");
    runtime.click(&find("control-value")?)?;
    runtime.press_key(window, Key::End)?;
    runtime.type_text(window, "8a")?;
    assert!(find("editor-preview")?.is_enabled());
    assert!(matches!(draft.action(&ui.get_edit_fields(), &state)?,
        core::Action::Set { change } if change.value == "#FF008A"));
    runtime.click(&find("rgb-G")?)?;
    runtime.press_key(window, Key::End)?;
    assert_eq!(ui.get_edit_fields().value, "#FFFF8A");
    assert_eq!(requests.get(), 1);
    Ok(())
}

pub(super) fn precise_levels_require_a_preview(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    use std::{cell::Cell, rc::Rc};
    let ui = view::new_flyout()?;
    let window = ui.window();
    ui.set_available_height(232.);
    runtime.set_size(window, (360, 232), 1.)?;
    let (mut state, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut state, &mut history, false);
    view::render(&ui, &state, "display", &history, 1);
    let token = ui
        .get_rows()
        .iter()
        .find(|row| row.name == "display_brightness")
        .unwrap()
        .choices
        .iter()
        .find(|choice| choice.label == "custom")
        .unwrap()
        .token;
    let draft = editor::Draft::open(&ui, &state, serde_json::from_str(&token)?)?;
    let requests = Rc::new(Cell::new(0));
    let count = requests.clone();
    ui.on_finish_edit(move || count.set(count.get() + 1));
    runtime.render(window)?;
    let find = |id| runtime.find_by_id(window, id);
    assert_eq!(ui.get_edit_options().row_count(), 100);
    assert_eq!(ui.get_edit_fields().selection, 74);
    assert!(!find("editor-preview")?.is_enabled());
    for key in [Key::Home, Key::RightArrow, Key::PageUp] {
        runtime.press_key(window, key)?;
    }
    assert_eq!(ui.get_edit_fields().selection, 11);
    runtime.click(&find("level-up")?)?;
    assert_eq!(ui.get_edit_fields().selection, 12);
    runtime.click(&find("level-down")?)?;
    assert_eq!(ui.get_edit_fields().selection, 11);
    ui.on_back(|| panic!("Cancelling a drag must keep the level editor open"));
    let rail = find("level-picker")?;
    runtime.press(&rail)?;
    assert_ne!(ui.get_edit_fields().selection, 11);
    runtime.press_key(window, Key::Escape)?;
    runtime.hover(&rail)?;
    runtime.release(&rail)?;
    assert_eq!(ui.get_edit_fields().selection, 11);
    runtime.click(&find("level-picker")?)?;
    assert_eq!(requests.get(), 0);
    runtime.press_key(window, Key::End)?;
    assert_eq!(ui.get_edit_fields().selection, 99);
    assert!(!find("level-up")?.is_enabled());
    assert!(find("editor-preview")?.is_enabled());
    runtime.press_key(window, Key::Return)?;
    assert_eq!(requests.get(), 1);
    assert!(matches!(draft.action(&ui.get_edit_fields(), &state)?,
        core::Action::Set { change } if change.value == 100));
    for _ in 0..3 {
        runtime.press_key(window, Key::Tab)?;
        runtime.render(window)?;
    }
    runtime.press_key(window, Key::Return)?;
    assert_eq!(ui.get_edit_fields().selection, 98);
    assert_eq!(requests.get(), 1);

    // A sparse firmware range is authoritative for typing as well as dragging.
    ui.set_editor("".into());
    runtime.render(window)?;
    let brightness = state
        .capabilities
        .iter_mut()
        .find(|cap| cap.kind == "display_brightness")
        .unwrap();
    brightness.choices = ["20", "41", "88"].map(String::from).into();
    brightness.current = 37.into();
    let draft = editor::Draft::open(&ui, &state, serde_json::from_str(&token)?)?;
    runtime.render(window)?;
    let type_value = |value| -> TestResult {
        runtime.click(&find("level-value")?)?;
        runtime.render(window)?;
        runtime.shortcut(window, &[Key::Control], 'a')?;
        runtime.type_text(window, value)?;
        runtime.render(window)?;
        Ok(())
    };
    // At minimum the decrease button is disabled. Forward tab traversal
    // from the footer must still reach the numeric input.
    runtime.press_key(window, Key::Home)?;
    assert_eq!(ui.get_edit_fields().selection, 0);
    for _ in 0..3 {
        runtime.press_key(window, Key::Tab)?;
        runtime.render(window)?;
    }
    runtime.type_text(window, "40")?;
    runtime.render(window)?;
    assert_eq!(ui.get_edit_fields().value, "40");
    assert_eq!(ui.get_edit_fields().selection, -1);
    assert!(!find("editor-preview")?.is_enabled());
    assert!(draft.action(&ui.get_edit_fields(), &state).is_err());
    runtime.press_key(window, Key::Return)?;
    assert_eq!(requests.get(), 1);
    runtime.press_key(window, Key::UpArrow)?;
    runtime.render(window)?;
    assert_eq!(ui.get_edit_fields().selection, 1);
    assert!(find("editor-preview")?.is_enabled());
    // Continue typing in the same field. This checks the displayed buffer,
    // not just the numeric selection used for preview.
    runtime.press_key(window, Key::End)?;
    runtime.type_text(window, "0")?;
    assert_eq!(ui.get_edit_fields().value, "410");
    assert!(!find("editor-preview")?.is_enabled());
    let rail = find("level-picker")?;
    runtime.press(&rail)?;
    assert!(ui.get_edit_fields().selection >= 0);
    runtime.press_key(window, Key::Escape)?;
    runtime.release(&rail)?;
    runtime.render(window)?;
    assert_eq!(ui.get_edit_fields().value, "410");
    assert_eq!(ui.get_edit_fields().selection, -1);
    assert!(!find("editor-preview")?.is_enabled());
    type_value("88")?;
    assert_eq!(ui.get_edit_fields().selection, 2);
    runtime.press_key(window, Key::Return)?;
    assert_eq!(requests.get(), 2);
    ui.set_preview("Brightness".into());
    runtime.render(window)?;
    ui.set_preview("".into());
    runtime.render(window)?;
    assert_eq!(ui.get_edit_fields().value, "88");
    assert!(matches!(draft.action(&ui.get_edit_fields(), &state)?,
        core::Action::Set { change } if change.value == 88));
    Ok(())
}

pub(super) fn controls_precede_details(runtime: &SnapshotRuntime) -> TestResult {
    use std::{cell::Cell, rc::Rc};
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 387), 1.)?;
    ui.set_available_height(387.);
    let (mut state, history) = fixture::sample()?;
    fixture::thinkpad(&mut state);
    state.simulated = false;
    let mut second = state.batteries[0].clone();
    second.id = "BAT1".into();
    state.batteries.push(second);
    let mut threshold = state
        .capabilities
        .iter()
        .find(|cap| cap.kind == "battery_charge_threshold")
        .unwrap()
        .clone();
    threshold.id.push_str(".BAT1");
    threshold.device = "BAT1".into();
    state.capabilities.push(threshold);
    let find = |id| runtime.find_by_id(window, id);
    view::render(&ui, &state, "battery", &history, 1);
    runtime.render(window)?;
    let pack = find("battery-details-BAT0")?;
    let next_pack_y = || find("battery-details-BAT1").unwrap().bounds().y;
    let collapsed = next_pack_y();
    assert!(find("setting-battery_charge_threshold-BAT0-0")?.is_visible());
    runtime.click(&pack)?;
    runtime.render(window)?;
    assert!(next_pack_y() > collapsed + 50.);
    state.batteries[0].percent = Some(69.);
    view::render(&ui, &state, "battery", &history, 1);
    runtime.render(window)?;
    assert!(next_pack_y() > collapsed + 50.);
    runtime.press_key(window, slint::platform::Key::Return)?;
    runtime.render(window)?;
    assert_eq!(next_pack_y(), collapsed);

    ui.set_target(Target {
        kind: "battery_charge_threshold".into(),
        device: "BAT1".into(),
    });
    view::render(&ui, &state, "battery", &history, 1);
    runtime.render(window)?;
    let request = find("setting-battery_charge_threshold-BAT1-0")?;
    assert!(request.bounds().y < find("battery-details-BAT0")?.bounds().y);
    let sent = Rc::new(Cell::new(false));
    let flag = sent.clone();
    ui.on_submit(move |token| {
        let action: core::Action = serde_json::from_str(&token).unwrap();
        flag.set(matches!(action, core::Action::Set { change } if change.device.as_deref() == Some("BAT1")));
    });
    runtime.click(&request)?;
    assert!(sent.get());

    ui.set_target(Default::default());
    fixture::temporary_charge(&mut state);
    let sparse = &mut state.batteries[1];
    *sparse = core::Battery {
        id: "BAT1".into(),
        percent: Some(42.),
        ..Default::default()
    };
    state.capabilities.reverse();
    view::render(&ui, &state, "battery", &history, 1);
    runtime.render(window)?;
    assert!(!find("battery-details-BAT1")?.is_enabled());
    let active = ui.get_rows().row_data(0).unwrap();
    assert_eq!(active.name, "battery_full");
    assert!(active.detail.contains("40 – 80%"));
    let restore = find("setting-battery_full-BAT0-0")?;
    assert!(restore.is_visible());
    let flag = sent.clone();
    sent.set(false);
    ui.on_submit(move |token| {
        let action: core::Action = serde_json::from_str(&token).unwrap();
        flag.set(
            matches!(action, core::Action::Set { change } if change.kind == "battery_full"
            && change.device.as_deref() == Some("BAT0") && change.value == false),
        );
    });
    runtime.click(&restore)?;
    assert!(sent.get());

    fixture::strix(&mut state);
    view::render(&ui, &state, "cooling", &history, 1);
    runtime.render(window)?;
    let fan = find("setting-cpu-fan-0")?;
    assert!(fan.is_visible());
    assert!(fan.bounds().y < find("cooling-readings")?.bounds().y);
    Ok(())
}

pub(super) fn threshold_editor_preserves_its_fields(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut state, history) = fixture::sample()?;
    fixture::thinkpad(&mut state);
    view::render(&ui, &state, "battery", &history, 1);
    ui.set_editor("battery_charge_threshold".into());
    runtime.render(window)?;
    assert!(!runtime.find_by_id(window, "editor-preview")?.is_enabled());
    ui.set_validation_error("threshold_order".into());
    runtime.click(&runtime.find_by_id(window, "charge-start")?)?;
    runtime.type_text(window, "40")?;
    runtime.press_key(window, Key::Return)?;
    runtime.type_text(window, "85")?;
    let fields = ui.get_edit_fields();
    assert_eq!(fields.value, "40");
    assert_eq!(fields.upper, "85");
    view::render(&ui, &state, "battery", &history, 1);
    runtime.render(window)?;
    assert!(runtime.find_by_id(window, "editor-preview")?.is_enabled());
    assert!(ui.get_validation_error().is_empty());
    assert_eq!(ui.get_edit_fields(), fields);
    // Stop -> Cancel -> Preview -> Start. The next Tab must stay in the sheet.
    for _ in 0..3 {
        runtime.press_key(window, Key::Tab)?;
        runtime.render(window)?;
    }
    runtime.press_key(window, Key::End)?;
    runtime.press_key(window, Key::Backspace)?;
    runtime.type_text(window, "5")?;
    assert_eq!(ui.get_edit_fields().value, "45");
    ui.set_preview("BAT0".into());
    runtime.render(window)?;
    ui.set_preview("".into());
    runtime.render(window)?;
    assert_eq!(ui.get_edit_fields().upper, "85");
    ui.set_editor("".into());
    runtime.render(window)?;
    let cap = state
        .capabilities
        .iter_mut()
        .find(|cap| cap.kind == "battery_charge_threshold")
        .unwrap();
    cap.step = Some(5);
    let draft = editor::Draft::open(
        &ui,
        &state,
        core::Action::Set {
            change: core::Change {
                kind: "battery_charge_threshold".into(),
                device: Some("BAT0".into()),
                value: serde_json::Value::Null,
            },
        },
    )?;
    let find = |key| runtime.find_by_id(window, key);
    runtime.render(window)?;
    assert!(!find("editor-preview")?.is_enabled());
    assert!(find("charge-preview-values").is_ok());
    runtime.click(&find("charge-start-up")?)?;
    runtime.render(window)?;
    assert_eq!(ui.get_edit_fields().value, "45");
    assert!(find("editor-preview")?.is_enabled());
    runtime.click(&find("charge-start-down")?)?;
    runtime.render(window)?;
    assert!(!find("editor-preview")?.is_enabled());
    let mut off_step = ui.get_edit_fields();
    off_step.upper = "83".into();
    ui.set_edit_fields(off_step);
    runtime.render(window)?;
    assert!(!find("editor-preview")?.is_enabled());
    runtime.click(&find("charge-stop-up")?)?;
    view::render(&ui, &state, "battery", &history, 1);
    runtime.render(window)?;
    let stepped = ui.get_edit_fields();
    assert_eq!(stepped.upper, "85");
    assert!(find("editor-preview")?.is_enabled());
    assert!(matches!(
        draft.action(&stepped, &state)?,
        core::Action::Set { change } if change.value == serde_json::json!([40, 85])
            && change.device.as_deref() == Some("BAT0")
    ));
    Ok(())
}
