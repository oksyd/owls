use super::TestResult;
use crate::*;

pub(super) fn recent_changes(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    use std::{cell::RefCell, rc::Rc};
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut state, history) = fixture::sample()?;
    fixture::laptop_controls(&mut state);
    let opened = Rc::new(RefCell::new(None));
    let track = opened.clone();
    ui.on_locate(move |kind, device| {
        track.replace(Some(Target { kind, device }));
    });
    let weak = ui.as_weak();
    ui.on_answer(move |yes| {
        assert!(!yes);
        weak.unwrap().set_result_view(ResultView::Closed);
    });
    let weak = ui.as_weak();
    ui.on_back(move || weak.unwrap().invoke_answer(false));
    ui.on_submit(|_| panic!("A receipt cannot request a write"));
    ui.on_adjust(|_| panic!("A receipt cannot replay a gesture"));
    let find = |key| runtime.find_by_id(window, key);
    view::render(&ui, &state, "all", &history, 1);
    assert!(!ui.get_tools().iter().any(|t| t.page == "changes"));
    receipt::record(&ui, partial_report());
    receipt::record(&ui, brightness_report());
    view::render(&ui, &state, "all", &history, 1);
    runtime.render(window)?;
    runtime.type_text(window, "history")?;
    runtime.render(window)?;
    assert_eq!(ui.get_results().row_data(0).unwrap().page, "changes");
    runtime.press_key(window, Key::Return)?;
    runtime.render(window)?;
    assert!(ui.get_showing_result() && !ui.get_confirmable());
    assert_eq!(ui.get_last_change().status, "verified");
    assert!(find("result-before-0").is_ok());
    assert!(find("result-older")?.is_enabled() && !find("result-newer")?.is_enabled());
    runtime.press_key(window, Key::LeftArrow)?;
    runtime.render(window)?;
    assert!(!find("result-older")?.is_enabled() && find("result-newer")?.is_enabled());
    runtime.click(&find("result-issues")?)?;
    runtime.render(window)?;
    assert!(find("result-setting-1").is_err());
    runtime.press_key(window, Key::RightArrow)?;
    runtime.render(window)?;
    runtime.click(&find("result-older")?)?;
    runtime.render(window)?;
    assert!(find("result-setting-2").is_ok());
    assert_eq!(ui.get_last_change().status, "verified");
    runtime.press_key(window, Key::Escape)?;
    runtime.render(window)?;
    assert!(!ui.get_modal() && ui.get_tool_query() == "history");
    runtime.press_key(window, Key::Return)?;
    runtime.render(window)?;
    assert!(ui.get_showing_result() && !find("result-newer")?.is_enabled());
    runtime.click(&find("result-close")?)?;
    let manual_switch = |status: &str, requested: &str| ChangeReport {
        status: status.into(),
        entries: model([ChangeLine {
            kind: "gpu_switch".into(),
            graphics: true,
            status: status.into(),
            previous_policy: "auto".into(),
            policy: "manual".into(),
            previous: "hybrid".into(),
            requested: requested.into(),
            reported: "hybrid".into(),
            ..Default::default()
        }]),
        ..Default::default()
    };
    // Selecting Standard while Optimized already uses the hybrid route
    // changes the policy only. Show the unchanged route exactly once.
    receipt::record(&ui, manual_switch("verified", "hybrid"));
    ui.set_result_view(ResultView::History);
    runtime.render(window)?;
    assert!(find("result-policy-0").is_ok() && find("result-reported-0").is_ok());
    assert!(find("result-before-0").is_err() && find("result-requested-0").is_err());
    runtime.press_key(window, Key::LeftArrow)?;
    runtime.render(window)?;
    assert!(find("result-policy-0").is_err() && find("result-requested-0").is_ok());
    runtime.click(&find("result-close")?)?;
    // Optimized stopped but Eco did not take effect. Keep the requested
    // mode next to the reported route, even if that route didn't change.
    receipt::record(&ui, manual_switch("unverified", "eco"));
    ui.set_result_view(ResultView::Attention);
    runtime.render(window)?;
    assert!(find("result-policy-0").is_ok() && find("result-before-0").is_ok());
    assert!(find("result-requested-0").is_ok() && find("result-reported-0").is_ok());
    runtime.click(&find("result-close")?)?;
    for i in 0..12 {
        let mut report = brightness_report();
        report.timestamp = i.to_string().into();
        receipt::record(&ui, report);
    }
    assert_eq!(ui.get_changes().row_count(), 10);
    assert_eq!(ui.get_last_change().timestamp, "11");
    assert_eq!(ui.get_changes().row_data(9).unwrap().timestamp, "2");
    // Paging while a heading is focused must not leave Enter bound to
    // whichever control happens to occupy the same row in the older report.
    ui.set_result_view(ResultView::History);
    runtime.render(window)?;
    runtime.press_key(window, Key::Tab)?;
    runtime.press_key(window, Key::Tab)?;
    runtime.render(window)?;
    runtime.press_key(window, Key::LeftArrow)?;
    runtime.render(window)?;
    assert!(find("result-newer")?.is_enabled());
    runtime.press_key(window, Key::Return)?;
    runtime.render(window)?;
    assert!(opened.borrow().is_none());
    assert!(!ui.get_modal());
    // Tab from the history pager into the live setting. A stale report
    // must not fall back to another display with the same control.
    ui.set_result_view(ResultView::History);
    runtime.render(window)?;
    assert!(find("result-open-0")?.is_enabled());
    runtime.press_key(window, Key::Tab)?;
    runtime.press_key(window, Key::Tab)?;
    runtime.press_key(window, Key::Return)?;
    assert_eq!(
        opened.take(),
        Some(Target {
            kind: "display_brightness".into(),
            device: "internal".into()
        })
    );
    assert!(!ui.get_modal());
    ui.set_result_view(ResultView::History);
    let panel = state
        .capabilities
        .iter_mut()
        .find(|cap| cap.kind == "display_brightness")
        .unwrap();
    panel.device = "external".into();
    view::render(&ui, &state, "all", &history, 1);
    runtime.render(window)?;
    assert!(!find("result-open-0")?.is_enabled());
    ui.set_online(false);
    runtime.render(window)?;
    assert!(!find("result-open-0")?.is_enabled());
    assert!(opened.borrow().is_none());
    Ok(())
}

pub(super) fn dismissals_keep_edits_by_default(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    for language in ["zh", "en"] {
        slint::select_bundled_translation(language)?;
        let ui = view::new_flyout()?;
        let window = ui.window();
        runtime.set_size(window, (360, 320), 1.)?;
        ui.set_available_height(320.);
        let weak = ui.as_weak();
        ui.on_answer(move |accept| {
            assert!(!accept, "The first focus must preserve the user's edits");
            weak.unwrap().set_decision(Decision::None);
        });
        for decision in [Decision::Discard, Decision::Update, Decision::Elevate] {
            ui.set_decision(decision);
            runtime.render(window)?;
            for key in ["review-cancel", "review-confirm"] {
                let bounds = runtime.find_by_id(window, key)?.bounds();
                assert!(bounds.width > 100. && bounds.y + bounds.height <= 320.);
            }
            runtime.press_key(window, Key::Tab)?;
            runtime.press_key(window, Key::Return)?;
            runtime.render(window)?;
            assert_eq!(ui.get_decision(), Decision::None);
        }
    }
    replaced_review_requires_new_focus(runtime)
}

fn replaced_review_requires_new_focus(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    use std::{cell::Cell, rc::Rc};

    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 300), 1.)?;
    ui.set_available_height(300.);
    ui.set_online(true);
    let answered = Rc::new(Cell::new(None));
    let calls = answered.clone();
    ui.on_answer(move |accepted| calls.set(Some(accepted)));
    ui.set_exit_warning(ExitWarning {
        busy: true,
        ..Default::default()
    });
    runtime.render(window)?;
    runtime.shortcut(window, &[Key::Shift], Key::Tab)?;
    runtime.shortcut(window, &[Key::Control], Key::Return)?;
    assert_eq!(answered.take(), None);
    runtime.press_key(window, Key::Return)?;
    assert_eq!(answered.take(), Some(true));

    // Retry can reveal a different exit decision in the same sheet.
    let confirm = || runtime.find_by_id(window, "review-confirm");
    runtime.press(&confirm()?)?;
    ui.set_exit_warning(ExitWarning {
        gpu: true,
        ..Default::default()
    });
    runtime.render(window)?;
    runtime.release(&confirm()?)?;
    assert_eq!(answered.take(), None);
    runtime.press_key(window, Key::Return)?;
    assert_eq!(answered.take(), None);
    runtime.press_key(window, Key::Tab)?;
    runtime.press_key(window, Key::Return)?;
    assert_eq!(answered.take(), Some(false));

    ui.set_exit_warning(Default::default());
    hardware_review(&ui, true);
    runtime.render(window)?;
    runtime.shortcut(window, &[Key::Shift], Key::Tab)?;
    runtime.press_key(window, Key::End)?;
    runtime.render(window)?;
    let mut reply = crate::core::Response::new(0, "Preview");
    ui.set_gpu_warning(true);
    for target in ["hybrid", "eco"] {
        reply.data = serde_json::json!([{
            "kind":"gpu_switch", "policy":"manual", "previous":"hybrid",
            "desired":"auto", "target":target, "status":"preview"
        }]);
        let plan = crate::plan::build(&ui, None, &reply);
        let entry = plan.entries.row_data(0).unwrap();
        let words = ui.global::<Words>();
        assert_eq!(entry.requested, words.invoke_graphics(target.into()));
        assert!(
            entry
                .note
                .contains(words.invoke_graphics("auto".into()).as_str())
        );
        assert!(!entry.unchanged);
        // The same button label can refer to a newly calculated route.
        runtime.press(&confirm()?)?;
        ui.set_plan(plan);
        runtime.render(window)?;
        runtime.release(&confirm()?)?;
        assert_eq!(answered.take(), None);
        let find = |id| runtime.find_by_id(window, id);
        assert_eq!(find("plan-current-0").is_ok(), target != "hybrid");
        assert!(find("plan-value-0")?.is_visible());
        assert!(find("review-warning")?.is_visible());
        runtime.press_key(window, Key::Return)?;
        assert_eq!(answered.take(), None);
        runtime.shortcut(window, &[Key::Shift], Key::Tab)?;
    }
    runtime.press_key(window, Key::Return)?;
    assert_eq!(answered.take(), Some(true));
    Ok(())
}

pub(super) fn review_and_diagnostics(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut state, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut state, &mut history, false);
    view::render(&ui, &state, "overview", &history, 1);
    let weak = ui.as_weak();
    ui.on_tune(move |index, _| {
        let ui = weak.unwrap();
        let mut levels = ui.get_levels();
        levels.selection = index;
        ui.set_confirmable(levels.checked == index && levels.current != index);
        ui.set_levels(levels);
    });
    ui.on_answer(|_| panic!("A slider must never confirm or dismiss a setting"));
    let find = |id| runtime.find_by_id(window, id);
    brightness_review(&ui);
    runtime.render(window)?;
    runtime.press_key(window, Key::Tab)?;
    runtime.render(window)?;
    runtime.press_key(window, Key::RightArrow)?;
    assert_eq!(ui.get_levels().selection, 40);
    runtime.press_key(window, Key::PageDown)?;
    assert_eq!(ui.get_levels().selection, 30);
    runtime.press_key(window, Key::PageUp)?;
    assert_eq!(ui.get_levels().selection, 40);
    runtime.render(window)?;
    assert!(!find("review-confirm")?.is_enabled());
    // Cancelling a drag restores the pending choice, not the checked value.
    ui.on_back(|| panic!("Cancelling a drag must keep the review open"));
    let rail = find("review-level-picker")?;
    runtime.press(&rail)?;
    assert_ne!(ui.get_levels().selection, 40);
    runtime.press_key(window, Key::Escape)?;
    runtime.release(&rail)?;
    runtime.render(window)?;
    assert_eq!(ui.get_levels().selection, 40);
    assert!(!find("review-confirm")?.is_enabled());
    runtime.click(&find("review-level-down")?)?;
    assert_eq!(ui.get_levels().selection, 39);
    runtime.render(window)?;
    assert!(find("review-confirm")?.is_enabled());
    runtime.click(&find("review-level-picker")?)?;
    assert_ne!(ui.get_levels().selection, 39);
    ui.set_levels(Default::default());
    ui.set_preview("".into());
    ui.set_confirmable(false);
    for cap in &mut state.capabilities {
        if matches!(
            cap.kind.as_str(),
            "display_refresh_rate" | "display_brightness"
        ) {
            cap.status = core::Status::DriverMissing;
        }
    }
    view::render(&ui, &state, "diagnostics", &history, 1);
    runtime.render(window)?;
    let driver = core::guidance::Reason::Driver.message();
    let issues = ui
        .get_guidance()
        .iter()
        .filter(|item| item.name == driver)
        .collect::<Vec<_>>();
    assert_eq!(issues.len(), 1);
    assert!(issues[0].issue);
    assert_eq!(issues[0].items.row_count(), 2);
    let link = format!("diagnostic-link-{driver}-0");
    let destination = issues[0].items.row_data(0).unwrap();
    assert_eq!(destination.page, "display");
    ui.on_submit(|_| panic!("Diagnostics must never submit a change"));
    let weak = ui.as_weak();
    ui.on_locate(move |kind, device| {
        weak.unwrap().set_target(Target { kind, device });
    });
    runtime.click(&find(&link)?)?;
    assert_eq!(ui.get_target().kind, destination.kind);
    assert_eq!(ui.get_target().device, destination.device);
    ui.set_target(Target::default());
    let toggle = format!("diagnostic-group-{driver}");
    runtime.click(&find(&toggle)?)?;
    view::render(&ui, &state, "diagnostics", &history, 1);
    runtime.render(window)?;
    assert!(find(&link).is_err());
    runtime.press_key(window, Key::Return)?;
    runtime.render(window)?;
    assert!(find(&link).is_ok());
    assert!(!ui.get_technical());
    runtime.click(&find("diagnostics-details")?)?;
    view::render(&ui, &state, "diagnostics", &history, 1);
    runtime.render(window)?;
    assert!(ui.get_technical());
    runtime.click(&find("diagnostics-details")?)?;
    assert!(!ui.get_technical());
    runtime.click(&find("diagnostic-group-adjustable")?)?;
    runtime.render(window)?;
    let adjustable = "diagnostic-link-adjustable-0";
    runtime.click(&find(adjustable)?)?;
    let target = ui.get_target();
    assert!(!target.kind.is_empty());
    view::render(&ui, &state, view::target_page(&target.kind), &history, 1);
    runtime.render(window)?;
    ui.set_target(Target::default());
    view::render(&ui, &state, "diagnostics", &history, 1);
    runtime.render(window)?;
    assert!(find(adjustable).is_ok());
    Ok(())
}

pub(super) fn draft_errors_clear_as_inputs_change(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 387), 1.)?;
    let (mut state, history) = fixture::sample()?;
    fixture::thinkpad(&mut state);
    view::render(&ui, &state, "profiles", &history, 1);
    ui.on_finish_edit(|| panic!("Editing a draft must not submit a preview"));
    let find = |id| runtime.find_by_id(window, id);
    let _draft = profiles::Draft::open(&ui, &state, None)?;
    runtime.render(window)?;
    assert!(!find("profile-preview")?.is_enabled());
    assert!(!find("profile-copy")?.is_enabled());
    ui.set_validation_error("profile_stale".into());
    runtime.click(&find("profile-name")?)?;
    runtime.type_text(window, "Work!")?;
    runtime.render(window)?;
    assert!(ui.get_validation_error().is_empty());
    assert!(!find("profile-preview")?.is_enabled());
    let hint = find("draft-hint")?.bounds();
    assert!(hint.y + hint.height <= find("profile-preview")?.bounds().y);
    runtime.shortcut(window, &[Key::Control], Key::Return)?;
    runtime.press_key(window, Key::Backspace)?;
    runtime.render(window)?;
    // The ThinkPad fixture has only charge settings, omitted by default.
    assert!(!find("profile-preview")?.is_enabled());
    let rows = ui.get_profile_fields();
    let mut field = rows.row_data(0).unwrap();
    field.selected = field.custom;
    field.start = "90".into();
    field.stop = "80".into();
    rows.set_row_data(0, field.clone());
    runtime.render(window)?;
    assert!(!find("profile-preview")?.is_enabled());
    field.start = "40".into();
    rows.set_row_data(0, field);
    runtime.render(window)?;
    assert!(find("profile-preview")?.is_enabled());
    assert!(find("profile-copy")?.is_enabled());
    assert!(find("draft-hint").is_err());

    let _import = editor::Draft::open(
        &ui,
        &state,
        core::Action::ProfileImport {
            toml: String::new(),
        },
    )?;
    let weak = ui.as_weak();
    ui.on_finish_edit(move || weak.unwrap().set_preview("Desk".into()));
    for (value, valid) in [
        ("", false),
        ("name =", false),
        (
            "version=1\nname='Desk'\n[performance]\nmode='balanced'",
            true,
        ),
    ] {
        ui.set_edit_fields(EditFields {
            value: value.into(),
            ..Default::default()
        });
        runtime.render(window)?;
        assert_eq!(find("editor-preview")?.is_enabled(), valid);
        runtime.shortcut(window, &[Key::Control], Key::Return)?;
        assert_eq!(ui.get_has_preview(), valid);
    }
    Ok(())
}

pub(super) fn keyboard_review_and_undo(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    use std::{cell::Cell, rc::Rc};
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 300), 1.)?;
    ui.set_available_height(300.);
    ui.set_online(true);
    ui.set_undo_change(brightness_change());
    let invoked = Rc::new(Cell::new(0));
    let count = invoked.clone();
    ui.on_undo_level(move || count.set(count.get() + 1));
    ui.on_answer(|_| panic!("Reading the sheet must not confirm or dismiss it"));
    let undo = || runtime.shortcut(window, &[Key::Control], 'z');
    let find = |id| runtime.find_by_id(window, id);
    let read = |id, close| -> TestResult {
        runtime.render(window)?;
        let top = find(id)?.bounds().y;
        let button = find(close)?.bounds().y;
        undo()?;
        for (down, up) in [
            (Key::DownArrow, Key::UpArrow),
            (Key::PageDown, Key::PageUp),
            (Key::End, Key::Home),
        ] {
            runtime.press_key(window, down)?;
            runtime.render(window)?;
            assert!(find(id)?.bounds().y < top, "{id} did not scroll");
            assert_eq!(find(close)?.bounds().y, button);
            runtime.press_key(window, up)?;
            runtime.render(window)?;
            assert!((find(id)?.bounds().y - top).abs() < 1.);
        }
        Ok(())
    };
    ui.set_preview("Battery charge limit\n".repeat(25).into());
    ui.set_confirmable(true);
    read("review-details", "review-cancel")?;
    ui.set_preview("".into());
    ui.set_confirmable(false);
    hardware_review(&ui, true);
    assert!(ui.get_has_preview() && ui.get_preview().is_empty());
    let plan = ui.get_plan();
    assert_eq!(plan.profile, "Travel");
    assert_eq!(plan.override_minutes, "15");
    assert_eq!(plan.entries.row_count(), 3);
    assert!(plan.display_change && !plan.may_restart);
    read("plan-profile", "review-confirm")?;
    assert!(find("review-warning").is_ok());
    runtime.press_key(window, Key::End)?;
    runtime.render(window)?;
    let last = find("plan-setting-2")?.bounds();
    assert!(last.y > 0. && last.y + last.height < find("review-confirm")?.bounds().y);

    // A matching screen mode does not interrupt the display. The service
    // can still pause automation, even if every setting already matches.
    let mut reply = crate::core::Response::new(0, "Preview");
    reply.data = serde_json::json!([
        {"kind":"display_refresh_rate", "device":"internal", "status":"preview",
         "previous":60, "desired":60, "override_minutes":15},
        {"kind":"battery_charge_limit", "device":"BAT0", "status":"preview",
         "previous":80, "desired":60, "driver_cached":true}
    ]);
    ui.set_risky(false);
    for (limit, unchanged) in [(60, 1), (80, 2)] {
        reply.data[1]["desired"] = limit.into();
        let plan = crate::plan::build(&ui, Some("Travel"), &reply);
        assert_eq!(plan.unchanged, unchanged);
        assert!(!plan.display_change && !plan.may_restart);
        ui.set_plan(plan);
        runtime.render(window)?;
        assert!(find("review-warning").is_err());
        assert!(find("plan-summary").is_ok() && find("plan-pause").is_ok());
        assert!(find("plan-unchanged-0").is_ok());
        assert_eq!(find("plan-unchanged-1").is_ok(), unchanged == 2);
        assert!(find("plan-note-1").is_ok() && find("review-confirm")?.is_enabled());
    }
    ui.set_plan(Default::default());
    ui.set_confirmable(false);
    assert!(!ui.get_has_preview());
    receipt::record(&ui, partial_report());
    ui.set_result_view(ResultView::History);
    read("result-setting-0", "result-close")?;
    runtime.press_key(window, Key::End)?;
    runtime.render(window)?;
    let end = find("result-setting-2")?.bounds().y;
    runtime.click(&find("result-issues")?)?;
    runtime.render(window)?;
    assert!(find("result-setting-2").is_err());
    runtime.press_key(window, Key::Return)?;
    runtime.render(window)?;
    assert!((find("result-setting-2")?.bounds().y - end).abs() < 1.);
    ui.set_result_view(ResultView::Closed);
    ui.set_page("updates".into());
    runtime.render(window)?;
    undo()?;
    ui.set_page("overview".into());
    ui.set_activity(Activity::Refresh);
    runtime.render(window)?;
    undo()?;
    ui.set_activity(Activity::Idle);
    runtime.render(window)?;
    runtime.shortcut(window, &[Key::Control, Key::Shift], 'Z')?;
    runtime.shortcut(window, &[Key::Control, Key::Alt], 'z')?;
    runtime.key_down(window, Key::Control)?;
    window.dispatch_event(slint::platform::WindowEvent::KeyPressRepeated { text: "z".into() });
    runtime.key_up(window, Key::Control)?;
    assert_eq!(invoked.get(), 0);
    undo()?;
    assert_eq!(invoked.get(), 1);
    ui.set_undo_change(Default::default());
    undo()?;
    assert_eq!(invoked.get(), 1);
    Ok(())
}
