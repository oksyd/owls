use super::TestResult;
use crate::*;

pub(super) fn profile_and_rule_search(runtime: &SnapshotRuntime) -> TestResult {
    use crate::core::Action;
    use std::{cell::RefCell, rc::Rc};
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 420), 1.)?;
    ui.set_available_height(420.);
    let (mut state, history) = fixture::sample()?;
    office_rule(&mut state, false);
    state.profiles.extend(["Commute".into(), "Travel".into()]);
    state.profile = Some("Travel".into());
    let submitted = Rc::new(RefCell::new(Vec::<Action>::new()));
    let log = submitted.clone();
    ui.on_submit(move |token| log.borrow_mut().push(serde_json::from_str(&token).unwrap()));
    let weak = ui.as_weak();
    ui.on_locate(move |kind, device| {
        let ui = weak.unwrap();
        ui.set_page(view::target_page(&kind).into());
        ui.set_target(Target { kind, device });
    });
    let render = |state: &core::Snapshot, page: &str| {
        view::render(&ui, state, page, &history, 1);
        runtime.render(window).map(|_| ())
    };
    render(&state, "profiles")?;
    let entries = ui.get_profile_page().items;
    assert_eq!(entries.row_data(0).unwrap().key, "Commute");
    assert!(
        entries
            .iter()
            .find(|item| item.key == "balanced")
            .unwrap()
            .rules
            .row_count()
            == 1
    );
    assert!(runtime.find_by_id(window, "profile-apply-Travel").is_err());
    runtime.click(&runtime.find_by_id(window, "profile-open-Travel")?)?;
    runtime.click(&runtime.find_by_id(window, "profile-apply-Commute")?)?;
    assert_eq!(
        submitted.take(),
        vec![
            Action::ProfileShow {
                name: "Travel".into()
            },
            Action::ProfileApply {
                name: "Commute".into()
            },
        ]
    );
    // Disabled rules still reference their profile. Inspecting a link
    // must navigate to that exact rule without issuing a delete request.
    let mut linked = state.automation.rule_details[0].clone();
    linked.rule.name = "Commute rule".into();
    linked.rule.profile = "Commute".into();
    linked.rule.disabled = true;
    state.automation.rules.push(linked.rule.name.clone());
    state.automation.rule_details.push(linked);
    render(&state, "profiles")?;
    let find = |key| runtime.find_by_id(window, key);
    assert!(find("profile-delete-Commute").is_err());
    runtime.click(&find("profile-links-Commute")?)?;
    render(&state, "profiles")?;
    assert_eq!(
        ui.get_profile_page()
            .items
            .row_data(0)
            .unwrap()
            .rules
            .row_data(0)
            .unwrap()
            .status,
        "disabled"
    );
    runtime.click(&find("profile-rule-Commute rule")?)?;
    assert_eq!(ui.get_target().kind, "rule");
    assert_eq!(ui.get_target().device, "Commute rule");
    render(&state, "automation")?;
    assert_eq!(
        ui.get_selected_rows().row_data(0).unwrap().name,
        "Commute rule"
    );
    let enable = || find("setting-Commute rule-1");
    assert!(!enable()?.is_enabled());
    state.automation.automatic_profiles.push("Commute".into());
    render(&state, "automation")?;
    assert!(enable()?.is_enabled());
    runtime.click(&enable()?)?;
    let toggle = submitted.take();
    assert_eq!(toggle.len(), 1);
    assert!(view::automation::is_toggle(&state, &toggle[0]));
    assert!(matches!(&toggle[0], Action::RuleSave { rule, .. }
        if rule.name == "Commute rule" && !rule.disabled));
    ui.set_target(Target::default());
    office_rule(&mut state, false);
    render(&state, "profiles")?;
    assert!(find("profile-delete-Commute")?.is_enabled());
    assert!(find("profile-links-Commute").is_err());
    assert!(submitted.borrow().is_empty());

    // A warning opens the affected rule without touching the active fallback.
    let mut failed = state.automation.rule_details[0].clone();
    failed.rule.name = "Travel rule".into();
    failed.error = Some("Readback mismatch".into());
    state.automation.rules.push(failed.rule.name.clone());
    state.automation.rule_details.push(failed);
    ui.on_adjust(|_| panic!("Inspecting a failed rule must not change any settings"));
    render(&state, "overview")?;
    assert_eq!(ui.get_data().automation.issues, 1);
    runtime.click(&runtime.find_by_id(window, "quick-automation")?)?;
    assert_eq!(ui.get_page(), "automation");
    assert_eq!(ui.get_target().device, "Travel rule");
    render(&state, "automation")?;
    let selected = ui.get_selected_rows().row_data(0).unwrap();
    assert_eq!(selected.name, "Travel rule");
    assert_eq!(selected.status, "error");
    assert!(
        selected
            .choices
            .iter()
            .any(|choice| choice.label == "edit_rule")
    );
    assert!(submitted.borrow().is_empty());
    runtime.click(&find("setting-Travel rule-1")?)?;
    let toggle = submitted.take();
    assert_eq!(toggle.len(), 1);
    assert!(view::automation::is_toggle(&state, &toggle[0]));
    assert!(matches!(&toggle[0], Action::RuleSave { rule, .. }
        if rule.name == "Travel rule" && rule.disabled));
    assert_eq!(state.automation.active_rule.as_deref(), Some("Office"));
    ui.set_target(Target::default());
    office_rule(&mut state, false);
    render(&state, "overview")?;
    assert_eq!(ui.get_data().automation.issues, 0);
    for (name, page) in [("Travel", "profiles"), ("Office", "automation")] {
        ui.set_target(Target::default());
        render(&state, "all")?;
        ui.set_tool_query(name.into());
        runtime.render(window)?;
        runtime.press_key(window, slint::platform::Key::Return)?;
        assert_eq!(ui.get_page(), page);
        assert_eq!(ui.get_target().device, name);
        render(&state, page)?;
        assert!(!ui.get_missing_target());
        if page == "profiles" {
            let first = ui.get_profile_page().items.row_data(0).unwrap();
            assert_eq!(first.key, name);
            assert!(first.targeted && first.active && first.apply.is_empty());
            state.profiles.retain(|p| p != name);
            state.profile = None;
        } else {
            assert_eq!(ui.get_selected_rows().row_data(0).unwrap().name, name);
            state.automation.rules.clear();
            state.automation.rule_details.clear();
        }
        render(&state, page)?;
        assert!(ui.get_missing_target());
        assert!(submitted.borrow().is_empty());
    }
    Ok(())
}

pub(super) fn result_and_rule_controls(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut state, history) = fixture::sample()?;
    view::render(&ui, &state, "diagnostics", &history, 1);
    receipt::record(&ui, partial_report());
    let weak = ui.as_weak();
    ui.on_back(move || weak.unwrap().invoke_answer(false));
    let weak = ui.as_weak();
    ui.on_answer(move |yes| {
        assert!(!yes);
        weak.unwrap().set_result_view(ResultView::Closed);
    });
    let find = |key| runtime.find_by_id(window, key);
    runtime.render(window)?;
    runtime.click(&find("last-change")?)?;
    runtime.render(window)?;
    assert!(ui.get_showing_result() && ui.get_modal() && !ui.get_confirmable());
    let issues = ui.get_last_change().issues;
    assert_eq!(issues.row_count(), 1);
    let issue = issues.row_data(0).unwrap();
    assert_eq!(issue.device, "BAT1");
    assert_eq!(issue.previous, "40 – 80%");
    assert_eq!(issue.requested, "55 – 90%");
    assert_eq!(issue.reported, "55 – 80%");
    runtime.press_key(window, Key::Tab)?;
    runtime.press_key(window, Key::Return)?;
    runtime.render(window)?;
    assert!(ui.get_showing_result());
    assert!(find("result-setting-0").is_ok() && find("result-setting-1").is_err());
    runtime.click(&find("result-issues")?)?;
    runtime.render(window)?;
    assert!(find("result-setting-2").is_ok());
    runtime.click(&find("result-issues")?)?;
    runtime.render(window)?;
    runtime.press_key(window, Key::Escape)?;
    assert!(!ui.get_showing_result());
    runtime.render(window)?;
    runtime.click(&find("last-change")?)?;
    runtime.render(window)?;
    assert!(find("result-setting-2").is_ok());
    runtime.click(&find("result-close")?)?;
    assert!(!ui.get_modal());
    ui.set_message(ui.get_last_change().status);
    runtime.render(window)?;
    assert!(find("back")?.is_enabled());
    runtime.click(&find("open-result")?)?;
    assert!(ui.get_showing_result());
    runtime.press_key(window, Key::Escape)?;
    ui.set_message("".into());

    office_rule(&mut state, false);
    view::render(&ui, &state, "automation", &history, 1);
    let token = ui
        .get_rows()
        .iter()
        .find_map(|r| r.choices.iter().find(|c| c.label == "create_rule"))
        .unwrap()
        .token;
    let draft = editor::Draft::open(&ui, &state, serde_json::from_str(&token)?)?;
    runtime.render(window)?;
    assert!(!find("editor-preview")?.is_enabled());
    let mut fields = ui.get_edit_fields();
    fields.value = " Office ".into();
    ui.set_edit_fields(fields.clone());
    runtime.render(window)?;
    assert!(!find("editor-preview")?.is_enabled());
    assert_eq!(
        draft.action(&fields, &state).unwrap_err(),
        "Rule name already exists"
    );
    ui.on_finish_edit(|| panic!("A duplicate name must block preview"));
    runtime.shortcut(window, &[Key::Control], Key::Return)?;
    fields.value = "Travel".into();
    fields.event = 2;
    fields.threshold = "25".into();
    fields.restore = "20".into();
    ui.set_edit_fields(fields.clone());
    runtime.render(window)?;
    assert!(!find("editor-preview")?.is_enabled());
    fields.restore = "40".into();
    fields.delay = "0.0001".into();
    assert_eq!(
        draft.action(&fields, &state).unwrap_err(),
        "invalid_duration"
    );
    fields.cooldown = std::mem::take(&mut fields.delay);
    assert_eq!(
        draft.action(&fields, &state).unwrap_err(),
        "invalid_cooldown"
    );
    fields.cooldown = "".into();
    ui.set_edit_fields(fields);
    runtime.render(window)?;
    assert!(find("editor-preview")?.is_enabled());
    runtime.click(&find("rule-disabled")?)?;
    assert!(
        matches!(draft.action(&ui.get_edit_fields(),&state)?,core::Action::RuleSave{rule,..} if rule.disabled)
    );
    runtime.click(&find("rule-enabled")?)?;
    assert!(!ui.get_edit_fields().disabled);
    assert_eq!(ui.get_edit_fields().threshold, "25");

    // A short tray must keep keyboard editing visible, including on the
    // return trip from preview. Keep the caret away from the rule name.
    ui.set_available_height(294.);
    runtime.set_size(window, (360, 294), 1.)?;
    runtime.render(window)?;
    runtime.click(&find("rule-name")?)?;
    for field in [
        "rule-trigger",
        "rule-threshold",
        "rule-reset",
        "editor-choice",
        "rule-duration",
        "rule-cooldown",
    ] {
        runtime.press_key(window, Key::Tab)?;
        runtime.render(window)?;
        assert!(find(field)?.is_visible(), "Tab left {field} off screen");
    }
    runtime.type_text(window, "12")?;
    assert_eq!(ui.get_edit_fields().cooldown, "12");
    runtime.type_text(window, ".0001")?;
    runtime.render(window)?;
    let input = find("rule-cooldown")?.bounds();
    let hint = find("draft-hint")?.bounds();
    assert!(
        input.y + input.height <= hint.y,
        "input={input:?}, hint={hint:?}"
    );
    runtime.press_key(window, Key::Backspace)?;
    runtime.render(window)?;
    assert!(find("editor-preview")?.is_enabled());
    let weak = ui.as_weak();
    ui.on_finish_edit(move || weak.unwrap().set_preview("Travel".into()));
    runtime.shortcut(window, &[Key::Control], Key::Return)?;
    runtime.render(window)?;
    assert!(ui.get_has_preview());
    ui.set_preview("".into());
    runtime.render(window)?;
    assert!(find("rule-cooldown")?.is_visible());
    runtime.press_key(window, Key::End)?;
    runtime.press_key(window, Key::Backspace)?;
    runtime.type_text(window, "3")?;
    assert_eq!(ui.get_edit_fields().cooldown, "12.003");
    assert_eq!(ui.get_edit_fields().value, "Travel");

    // A missing profile must remain selectable so its rule can be disabled.
    state.automation.automatic_profiles.clear();
    let rule = state.automation.rule_details[0].rule.clone();
    let action = core::Action::RuleSave {
        previous: Some(rule.name.clone()),
        rule,
        revision: state.automation.config_revision,
    };
    let missing = editor::Draft::open(&ui, &state, action)?;
    let mut fields = ui.get_edit_fields();
    assert_eq!(
        ui.invoke_check_rule(fields.clone()),
        "rule_profile_unavailable"
    );
    fields.disabled = true;
    assert!(ui.invoke_check_rule(fields.clone()).is_empty());
    assert!(
        matches!(missing.action(&fields, &state)?, core::Action::RuleSave { rule, .. }
        if rule.disabled && rule.profile == "balanced")
    );
    Ok(())
}

fn profile_draft_restores_original_limits(runtime: &SnapshotRuntime) -> TestResult {
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut state, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut state, &mut history, false);
    view::render(&ui, &state, "profiles", &history, 1);
    let legacy =
        core::profile::Profile::parse("version = 1\nname = 'Desk'\n[battery]\ncharge_limit = 80")?;
    let draft = profiles::Draft::open(&ui, &state, Some(legacy.clone()))?;
    let editing = editor::Editing::begin(&ui, editor::Draft::Profile(draft.clone()));
    let selection = ui.global::<ProfileSelection>();
    let fields = ui.get_profile_fields();
    let choose = |index| selection.invoke_choose(fields.clone(), 0, index);
    let modified = || selection.invoke_summary(fields.clone()).modified;
    let preview = || runtime.find_by_id(window, "profile-preview");
    runtime.render(window)?;
    choose(2);
    assert!(modified() && editing.confirm_discard(&ui));
    choose(1);
    assert!(!modified() && !editing.confirm_discard(&ui));

    // A name-only copy keeps the implicit battery slot portable.
    let copy = draft.compose("Home")?;
    assert_eq!(copy.name, "Home");
    assert_eq!(copy.battery, legacy.battery);
    assert!(matches!(
        draft.action("Home", &state)?,
        core::Action::ProfileSave { previous: None, .. }
    ));
    assert!(draft.compose("Invalid!").is_err());

    choose(fields.row_data(0).unwrap().custom);
    let mut limit = fields.row_data(0).unwrap();
    limit.stop = "080".into();
    fields.set_row_data(0, limit.clone());
    runtime.render(window)?;
    assert!(!modified() && !editing.confirm_discard(&ui));
    assert!(!preview()?.is_enabled());
    assert!(runtime.find_by_id(window, "profile-copy")?.is_enabled());
    assert_eq!(draft.compose("Desk")?, legacy);
    limit.stop = "85".into();
    fields.set_row_data(0, limit);
    runtime.render(window)?;
    assert!(preview()?.is_enabled());
    assert_eq!(draft.compose("Desk")?.battery.unwrap().charge_limit, 85);

    // A different preset hides the custom input but keeps it recoverable.
    choose(1);
    assert!(modified() && editing.confirm_discard(&ui));
    assert_eq!(draft.compose("Desk")?, legacy);
    selection.invoke_reset(fields.clone());
    assert!(!modified() && !editing.confirm_discard(&ui));
    Ok(())
}

pub(super) fn profile_selection_survives_polling_and_review(
    runtime: &SnapshotRuntime,
) -> TestResult {
    use slint::platform::Key;
    profile_draft_restores_original_limits(runtime)?;
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut state, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut state, &mut history, false);
    state.automation.config_revision = 12;
    view::render(&ui, &state, "profiles", &history, 1);
    let builtin = core::profile::Profile::builtin(&state, "balanced").unwrap();
    let first = profiles::Draft::open(&ui, &state, Some(builtin.clone()))?;
    let suggested = ui.get_edit_fields().value.to_string();
    let saved = first.compose(&suggested)?;
    assert_ne!(saved.name, "balanced");
    state.profiles.push(suggested.clone());
    view::render(&ui, &state, "profiles", &history, 1);
    let next = profiles::Draft::open(&ui, &state, Some(builtin))?;
    let alternate = ui.get_edit_fields().value;
    assert_eq!(alternate.as_str(), format!("{suggested} 2"));
    assert!(matches!(
        next.action(&alternate, &state)?,
        core::Action::ProfileSave { previous: None, .. }
    ));
    let preview = || runtime.find_by_id(window, "profile-preview");
    let copy = || runtime.find_by_id(window, "profile-copy");
    runtime.render(window)?;
    assert!(preview()?.is_enabled() && copy()?.is_enabled());
    for name in ["balanced", &suggested] {
        ui.set_edit_fields(EditFields {
            value: name.into(),
            ..Default::default()
        });
        runtime.render(window)?;
        assert!(!preview()?.is_enabled() && !copy()?.is_enabled());
    }
    let custom = profiles::Draft::open(&ui, &state, Some(saved.clone()))?;
    runtime.render(window)?;
    assert!(!preview()?.is_enabled() && copy()?.is_enabled());
    let selection = ui.global::<ProfileSelection>();
    let original = ui.get_editor_prompt();
    assert!(!selection.invoke_is_copy(format!(" {suggested} ").into(), original.clone()));
    assert!(selection.invoke_is_copy("Another".into(), original));
    assert_eq!(custom.compose(&suggested)?, saved);
    assert_eq!(
        custom.action(&suggested, &state).unwrap_err(),
        "Profile is unchanged"
    );
    ui.set_editor("".into());
    runtime.render(window)?;
    let draft = profiles::Draft::open(&ui, &state, None)?;
    runtime.render(window)?;
    runtime.click(&runtime.find_by_id(window, "profile-name")?)?;
    runtime.type_text(window, "Meetings")?;
    let find = |id| runtime.find_by_id(window, id);
    let fields = ui.get_profile_fields();
    let initial = fields.iter().collect::<Vec<_>>();
    runtime.render(window)?;
    let selected = || selection.invoke_summary(fields.clone());
    assert!(selected().count >= 2 && !find("profile-reset")?.is_enabled());
    let title = |key: &str| ui.global::<Words>().invoke_title(key.into());
    let keyboard = initial
        .iter()
        .find(|f| f.label == title("keyboard_backlight"))
        .unwrap();
    assert_eq!(
        keyboard.choices.row_data(1).unwrap(),
        title("backlight_mid")
    );
    runtime.click(&find("profile-clear")?)?;
    runtime.render(window)?;
    assert_eq!(selected().count, 0);
    assert!(!find("profile-clear")?.is_enabled() && find("profile-reset")?.is_enabled());
    assert!(!preview()?.is_enabled() && !copy()?.is_enabled());
    runtime.click(&find("profile-include-0")?)?;
    runtime.render(window)?;
    assert_eq!(selected().count, 1);
    assert!(preview()?.is_enabled());
    let single = draft.compose("Meetings")?;
    assert_eq!(single.changes()?.len(), 1);
    assert!(single.performance.is_some());
    runtime.click(&find("profile-reset")?)?;
    runtime.render(window)?;
    assert_eq!(fields.iter().collect::<Vec<_>>(), initial);
    assert_eq!(ui.get_edit_fields().value, "Meetings");
    assert!(!find("profile-reset")?.is_enabled());
    runtime.click(&find("profile-name")?)?;
    runtime.press_key(window, Key::Tab)?;
    runtime.press_key(window, Key::UpArrow)?;
    runtime.render(window)?;
    assert_eq!(ui.get_profile_fields().row_data(0).unwrap().selected, 0);
    let weak = ui.as_weak();
    ui.on_finish_edit(move || weak.unwrap().set_preview("Meetings".into()));
    runtime.shortcut(window, &[Key::Control], Key::Return)?;
    assert!(ui.get_has_preview());
    view::render(&ui, &state, "profiles", &history, 1);
    runtime.render(window)?;
    ui.set_preview("".into());
    runtime.render(window)?;
    runtime.press_key(window, Key::DownArrow)?;
    assert_eq!(fields.row_data(0).unwrap().selected, 1);
    runtime.press_key(window, Key::UpArrow)?;
    assert_eq!(fields.row_data(0).unwrap().selected, 0);
    // An offline editor can reconnect, but the same click must never save.
    let weak = ui.as_weak();
    ui.on_rescan(move || weak.unwrap().set_draft_blocked(false));
    ui.on_finish_edit(|| panic!("Recovery must not submit a draft"));
    ui.set_draft_blocked(true);
    runtime.render(window)?;
    runtime.click(&runtime.find_by_id(window, "profile-preview")?)?;
    assert!(!ui.get_draft_blocked());
    ui.set_exit_warning(ExitWarning {
        charging: true,
        draft: true,
        ..Default::default()
    });
    let weak = ui.as_weak();
    ui.on_answer(move |yes| {
        assert!(!yes);
        weak.unwrap().set_exit_warning(ExitWarning::default());
    });
    runtime.render(window)?;
    runtime.press_key(window, Key::Tab)?;
    runtime.press_key(window, Key::Return)?;
    runtime.render(window)?;
    assert!(!ui.get_quitting());
    let profile = draft.compose(&ui.get_edit_fields().value)?;
    assert_eq!(profile.name, "Meetings");
    assert!(profile.performance.is_none() && profile.battery.is_none());
    assert_eq!(profile.lighting.unwrap().brightness, Some(2));
    Ok(())
}

pub(super) fn dual_battery_profiles_keep_their_slot_assignments(
    runtime: &SnapshotRuntime,
) -> TestResult {
    use slint::platform::Key;
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut state, history) = fixture::sample()?;
    fixture::thinkpad(&mut state);
    // Use the physical-device guards with independently addressed packs.
    state.simulated = false;
    let mut second = state.batteries[0].clone();
    second.id = "BAT1".into();
    second.end = Some(60);
    state.batteries.insert(0, second);
    for mut cap in state.capabilities.clone() {
        if cap.kind.starts_with("battery_charge_") {
            cap.device = "BAT1".into();
            cap.id.push_str(".BAT1");
            if cap.kind == "battery_charge_threshold" {
                cap.current = serde_json::json!([40, 60]);
            } else {
                cap.current = serde_json::json!(60);
            }
            state.capabilities.insert(0, cap);
        }
    }
    state.automation.config_revision = 7;
    view::render(&ui, &state, "profiles", &history, 1);
    let draft = profiles::Draft::open(&ui, &state, None)?;
    let rows = ui.get_profile_fields();
    assert_eq!(rows.row_count(), 2);
    for i in 0..2 {
        let mut field = rows.row_data(i).unwrap();
        assert!(field.pair && field.label.contains(&format!("BAT{i}")));
        assert_eq!(field.selected, 0);
        field.selected = if i == 0 { field.custom } else { 1 };
        rows.set_row_data(i, field);
    }
    runtime.render(window)?;
    runtime.click(&runtime.find_by_id(window, "profile-stop-0")?)?;
    runtime.press_key(window, Key::End)?;
    runtime.press_key(window, Key::Backspace)?;
    runtime.type_text(window, "7")?;
    view::render(&ui, &state, "profiles", &history, 1);
    runtime.render(window)?;
    let profile = draft.compose("Travel")?;
    assert_eq!(profile.batteries[0].device.as_deref(), Some("BAT0"));
    assert_eq!(profile.batteries[0].charge_limit, 87);
    assert_eq!(profile.batteries[1].device.as_deref(), Some("BAT1"));
    assert_eq!(profile.batteries[1].charge_limit, 60);
    assert!(draft.action("Travel", &state).is_ok());
    // Temporarily omitting one battery must retain its precise edits and
    // leave the other battery associated with the same physical slot.
    let toggle = || runtime.click(&runtime.find_by_id(window, "profile-include-0")?);
    toggle()?;
    runtime.render(window)?;
    let one = draft.compose("Travel")?;
    assert_eq!(one.battery.unwrap().device.as_deref(), Some("BAT1"));
    toggle()?;
    runtime.render(window)?;
    assert_eq!(draft.compose("Travel")?, profile);
    let mut field = rows.row_data(0).unwrap();
    field.start = "95".into();
    rows.set_row_data(0, field.clone());
    assert_eq!(draft.compose("Travel").unwrap_err(), "threshold_order");
    field.start = "42".into();
    rows.set_row_data(0, field);
    let replacement = state
        .capabilities
        .iter_mut()
        .find(|c| c.device == "BAT1" && c.kind == "battery_charge_threshold")
        .unwrap();
    replacement.id.push_str(".replacement");
    assert!(draft.action("Travel", &state).is_err());
    let mut omit = rows.row_data(1).unwrap();
    omit.selected = 0;
    rows.set_row_data(1, omit);
    let one = draft.compose("Travel")?;
    assert_eq!(one.battery.unwrap().start, Some(42));
    assert!(draft.action("Travel", &state).is_ok());
    runtime.render(window)?;
    runtime.click(&runtime.find_by_id(window, "profile-reset")?)?;
    assert_eq!(rows.row_data(0).unwrap().stop, "80");
    assert!(rows.iter().all(|row| row.selected == 0));

    // The profile editor uses the pack's own step and offers the nearest
    // valid correction even when both typed percentages are off-grid.
    state
        .capabilities
        .iter_mut()
        .find(|c| c.device == "BAT0" && c.kind == "battery_charge_threshold")
        .unwrap()
        .step = Some(5);
    let stepped = profiles::Draft::open(&ui, &state, None)?;
    ui.set_edit_fields(EditFields {
        value: "Travel".into(),
        ..Default::default()
    });
    let rows = ui.get_profile_fields();
    let mut field = rows.row_data(0).unwrap();
    field.selected = field.custom;
    field.start = "42".into();
    field.stop = "87".into();
    rows.set_row_data(0, field);
    runtime.render(window)?;
    let find = |id| runtime.find_by_id(window, id);
    assert!(find("profile-range-0").is_ok() && find("draft-hint").is_ok());
    assert!(!find("profile-preview")?.is_enabled());
    assert!(stepped.action("Travel", &state).is_err());
    runtime.click(&find("profile-start-0-up")?)?;
    runtime.render(window)?;
    assert_eq!(rows.row_data(0).unwrap().start, "45");
    assert!(!find("profile-preview")?.is_enabled());
    runtime.click(&find("profile-stop-0-down")?)?;
    runtime.render(window)?;
    assert_eq!(rows.row_data(0).unwrap().stop, "85");
    assert!(find("profile-preview")?.is_enabled() && find("draft-hint").is_err());
    assert!(stepped.action("Travel", &state).is_ok());
    assert_eq!(rows.row_data(1).unwrap().selected, 0);

    let import = crate::core::Request::new(crate::core::Action::ProfileImport {
        toml: toml::to_string(&stepped.compose("Travel")?)?,
    });
    let mut reply = crate::core::Response::new(0, "Preview");
    reply.snapshot = Some(state);
    reply.data = serde_json::json!({"name":"Travel","changes":1});
    let profile = profiles::verified(&import, &reply).unwrap();
    let preview = profiles::preview(&ui, &profile, &reply);
    assert!(preview.contains("Travel") && preview.contains("BAT0") && preview.contains("45 – 85%"));
    Ok(())
}
