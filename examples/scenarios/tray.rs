use super::TestResult;
use crate::*;

pub(super) fn long_choices_wrap_and_active_settings_do_nothing(
    runtime: &SnapshotRuntime,
) -> TestResult {
    use std::{cell::RefCell, rc::Rc};
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let sent = Rc::new(RefCell::new(Vec::new()));
    let log = sent.clone();
    ui.on_submit(move |s| log.borrow_mut().push(s.to_string()));
    ui.set_online(true);
    ui.set_page("firmware".into());
    ui.set_rows(model([Row {
        name: "thermal".into(),
        selector: "firmware".into(),
        choices: model(
            [
                "Balanced",
                "Custom thermal mode with the fan running continuously on battery",
            ]
            .into_iter()
            .enumerate()
            .map(|(i, name)| Choice {
                label: name.into(),
                token: name.into(),
                selected: i == 0,
                literal: true,
            }),
        ),
        ..Default::default()
    }]));
    runtime.render(window)?;
    let current = runtime.find_by_id(window, "setting-thermal-0")?;
    let other = runtime.find_by_id(window, "setting-thermal-1")?;
    assert!(other.bounds().height > 32. && other.bounds().y > current.bounds().y);
    runtime.click(&current)?;
    assert!(sent.borrow().is_empty());
    runtime.click(&other)?;
    assert_eq!(sent.borrow().len(), 1);
    Ok(())
}

pub(super) fn shortcut_focus_follows_the_control(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;

    let ui = view::new_flyout()?;
    let window = ui.window();
    ui.set_available_height(266.);
    runtime.set_size(window, (360, 266), 1.)?;
    let (mut snapshot, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut snapshot, &mut history, false);
    view::render(&ui, &snapshot, "shortcuts", &history, 1);
    let writable = std::rc::Rc::new(std::cell::Cell::new(true));
    let can_save = writable.clone();
    view::shortcuts::bind(&ui, move |panel, saved| {
        if !can_save.get() || !view::shortcuts::install(panel, saved) {
            return false;
        }
        view::render_flyout(panel, &snapshot);
        true
    });
    ui.on_submit(|_| panic!("Reordering shortcuts must never change hardware"));
    runtime.render(window)?;

    // Keep moving one control past the viewport edge in both directions.
    let find = |id| runtime.find_by_id(window, id);
    let check_row = |index| -> TestResult {
        runtime.render(window)?;
        assert_eq!(
            ui.get_home_items().row_data(index).unwrap().kind,
            "gpu_switch"
        );
        assert!(find("shortcut-toggle-gpu_switch/")?.is_visible());
        Ok(())
    };
    let last = ui.get_home_visible().row_count() - 1;
    runtime.click(&find("shortcut-down-gpu_switch/")?)?;
    check_row(2)?;
    for index in 3..=last {
        runtime.press_key(window, Key::Space)?;
        check_row(index)?;
    }
    let bottom = ui.get_scroll_offset();
    assert!(bottom > 0.);
    runtime.click(&find("shortcut-up-gpu_switch/")?)?;
    check_row(last - 1)?;
    for index in (0..last - 1).rev() {
        runtime.press_key(window, Key::Return)?;
        check_row(index)?;
    }
    assert!(ui.get_scroll_offset() < bottom);

    // The move button is disabled at the edge. The same control's switch
    // takes focus and remains reachable on either side of the hidden heading.
    runtime.press_key(window, Key::Space)?;
    check_row(last)?;
    assert!(ui.get_home_items().row_data(last).unwrap().hidden);
    runtime.press_key(window, Key::Space)?;
    check_row(0)?;
    assert!(!ui.get_home_items().row_data(0).unwrap().hidden);

    // Moving back manually is a new edit. Undo must still cover both moves.
    let count = ui.get_home_undo().row_count();
    runtime.shortcut(window, &[Key::Control], Key::DownArrow)?;
    check_row(1)?;
    runtime.shortcut(window, &[Key::Control], Key::UpArrow)?;
    check_row(0)?;
    assert_eq!(ui.get_home_undo().row_count(), count + 2);
    runtime.shortcut(window, &[Key::Control], 'z')?;
    check_row(1)?;
    runtime.shortcut(window, &[Key::Control], 'z')?;
    check_row(0)?;
    assert_eq!(ui.get_home_redo().row_count(), 2);

    writable.set(false);
    runtime.shortcut(window, &[Key::Control], 'y')?;
    check_row(0)?;
    assert_eq!(ui.get_home_redo().row_count(), 2);
    writable.set(true);
    runtime.shortcut(window, &[Key::Control], 'y')?;
    check_row(1)?;
    runtime.shortcut(window, &[Key::Control, Key::Shift], 'Z')?;
    check_row(0)?;
    assert_eq!(ui.get_home_redo().row_count(), 0);
    // The switch, not its former slot, keeps focus across history changes.
    runtime.press_key(window, Key::Space)?;
    check_row(last)?;
    assert!(ui.get_home_items().row_data(last).unwrap().hidden);
    runtime.shortcut(window, &[Key::Control], 'z')?;
    check_row(0)?;
    runtime.shortcut(window, &[Key::Control], 'y')?;
    check_row(last)?;
    runtime.shortcut(window, &[Key::Control], 'z')?;
    check_row(0)?;
    runtime.shortcut(window, &[Key::Control], Key::DownArrow)?;
    check_row(1)?;
    runtime.shortcut(window, &[Key::Control], Key::UpArrow)?;
    check_row(0)?;

    // A different edit replaces the redo branch, including after a failed save.
    runtime.shortcut(window, &[Key::Control], 'z')?;
    check_row(1)?;
    writable.set(false);
    runtime.click(&find("shortcut-down-gpu_switch/")?)?;
    check_row(1)?;
    assert_eq!(ui.get_home_redo().row_count(), 1);
    writable.set(true);
    runtime.click(&find("shortcut-down-gpu_switch/")?)?;
    check_row(2)?;
    assert_eq!(ui.get_home_redo().row_count(), 0);
    ui.set_activity(Activity::Refresh);
    runtime.render(window)?;
    assert!(ui.get_lock_shortcuts());
    runtime.shortcut(window, &[Key::Control], 'z')?;
    check_row(2)?;
    assert_eq!(ui.get_home_redo().row_count(), 0);
    Ok(())
}

pub(super) fn customize_the_tray_without_touching_hardware(
    runtime: &SnapshotRuntime,
) -> TestResult {
    use std::{cell::Cell, rc::Rc};
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut snapshot, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut snapshot, &mut history, false);
    view::shortcuts::bind(&ui, view::shortcuts::install);
    let weak = ui.as_weak();
    ui.on_navigate(move |page| weak.unwrap().set_page(page));
    ui.on_submit(|_| panic!("Layout actions must never issue a hardware request"));
    let render = |page| {
        view::render(&ui, &snapshot, page, &history, 1);
        runtime.render(window).map(|_| ())
    };
    let click = |id: &str| runtime.click(&runtime.find_by_id(window, id)?);
    ui.set_available_height(266.);
    runtime.set_size(window, (360, 266), 1.)?;
    render("shortcuts")?;
    runtime.scroll(
        &runtime.find_by_id(window, "shortcut-toggle-performance_profile/")?,
        0.,
        -65.,
    )?;
    runtime.render(window)?;
    let offset = ui.get_scroll_offset();
    assert!(offset > 0.);
    ui.set_error("settings_write_error".into());
    render("shortcuts")?;
    assert!((ui.get_scroll_offset() - offset).abs() < 1.);
    click("dismiss-error")?;
    assert!(ui.get_error().is_empty());
    render("settings")?;
    assert_eq!(ui.get_scroll_offset(), 0.);
    ui.set_resume_offset(offset);
    render("shortcuts")?;
    assert!((ui.get_scroll_offset() - offset).abs() < 1.);
    // While disconnected, offer recovery instead of editing stale rows.
    ui.set_resume_offset(ui.get_scroll_offset());
    ui.set_online(false);
    runtime.render(window)?;
    assert!(ui.get_lock_shortcuts());
    assert!(runtime.find_by_id(window, "retry-connection").is_ok());
    assert!(
        runtime
            .find_by_id(window, "shortcut-toggle-gpu_switch/")
            .is_err()
    );
    render("shortcuts")?;
    assert!(
        (ui.get_scroll_offset() - offset).abs() < 1.,
        "Scroll offset changed from {offset} to {} on reconnect",
        ui.get_scroll_offset()
    );
    ui.set_available_height(498.);
    runtime.set_size(window, (360, 498), 1.)?;
    render("all")?;
    click("edit-shortcuts")?;
    assert_eq!(ui.get_page(), "shortcuts");
    render("shortcuts")?;
    assert_eq!(ui.get_home_visible().row_count(), 6);
    assert!(!ui.get_lock_shortcuts());
    // The first saved change can be undone even though the default layout
    // has no persisted rows. Repainting does not consume the undo offer.
    click("shortcut-top-display_brightness/internal")?;
    render("shortcuts")?;
    assert_eq!(
        ui.get_home_visible().row_data(0).unwrap().kind,
        "display_brightness"
    );
    assert!(
        !runtime
            .find_by_id(window, "shortcut-top-display_brightness/internal")?
            .is_enabled()
    );
    assert_eq!(ui.get_home_undo().row_count(), 1);
    render("shortcuts")?;
    click("shortcut-undo")?;
    render("shortcuts")?;
    assert_eq!(ui.get_home_undo().row_count(), 0);
    assert_eq!(ui.get_home_order().row_count(), 0);
    click("shortcut-redo")?;
    render("shortcuts")?;
    assert_eq!(
        ui.get_home_visible().row_data(0).unwrap().kind,
        "display_brightness"
    );
    click("shortcut-undo")?;
    render("shortcuts")?;
    assert_eq!(
        ui.get_home_visible().row_data(0).unwrap().kind,
        "performance_profile"
    );
    assert!(
        ui.get_home_items()
            .iter()
            .any(|item| item.kind == "display_panel_overdrive" && item.hidden)
    );
    click("shortcut-up-gpu_switch/")?;
    render("shortcuts")?;
    assert_eq!(
        ui.get_home_visible().row_data(0).unwrap().kind,
        "gpu_switch"
    );
    click("shortcut-toggle-gpu_switch/")?;
    render("overview")?;
    assert_eq!(ui.get_home_undo().row_count(), 0);
    assert_eq!(ui.get_home_redo().row_count(), 0);
    assert!(runtime.find_by_id(window, "quick-details-gpu").is_err());
    assert_eq!(ui.get_home_visible().row_count(), 5);
    render("gpu")?;
    assert_eq!(ui.get_page(), "gpu");
    assert_eq!(ui.get_data().graphics.choices.row_count(), 4);
    render("shortcuts")?;
    click("shortcut-reset")?;
    render("shortcuts")?;
    assert_eq!(ui.get_home_visible().row_count(), 6);
    click("shortcut-undo")?;
    render("shortcuts")?;
    assert_eq!(ui.get_home_visible().row_count(), 5);
    assert!(
        runtime
            .find_by_id(window, "shortcut-up-gpu_switch/")
            .is_err()
    );
    click("shortcut-show-all")?;
    render("shortcuts")?;
    assert_eq!(ui.get_home_visible().row_count(), 7);
    assert_eq!(
        ui.get_home_visible().row_data(0).unwrap().kind,
        "gpu_switch"
    );
    click("shortcut-undo")?;
    render("shortcuts")?;
    assert_eq!(ui.get_home_visible().row_count(), 5);
    assert_eq!(ui.get_home_undo().row_count(), 0);
    click("shortcut-reset")?;
    render("overview")?;
    assert_eq!(ui.get_home_visible().row_count(), 6);
    assert_eq!(ui.get_home_undo().row_count(), 0);
    assert_eq!(
        ui.get_home_visible().row_data(0).unwrap().kind,
        "performance_profile"
    );
    assert!(runtime.find_by_id(window, "quick-details-gpu").is_ok());

    // A star never follows the adjacent navigation link or toggles hardware.
    // Hiding a control leaves it searchable with its current value intact.
    let visible = |key: &str| ui.get_home_visible().iter().any(|item| item.key == key);
    let optional = "display_panel_overdrive/internal";
    assert!(!visible(optional));
    render("all")?;
    runtime.type_text(window, "overdrive")?;
    runtime.render(window)?;
    assert_eq!(ui.get_results().row_count(), 1);
    assert!(ui.get_results().row_data(0).unwrap().shortcut.hidden);
    runtime.shortcut(window, &[slint::platform::Key::Control], 'd')?;
    render("all")?;
    assert!(visible(optional));
    assert_eq!(ui.get_tool_query(), "overdrive");
    assert_eq!(ui.get_tool_choice().kind, "display_panel_overdrive");
    click("quick-star-display_panel_overdrive/internal")?;
    assert_eq!(ui.get_page(), "all");
    render("all")?;
    assert!(!visible(optional));
    assert!(ui.get_results().row_data(0).unwrap().shortcut.hidden);
    assert_eq!(ui.get_results().row_data(0).unwrap().detail, "Enabled");
    assert!(view::shortcuts::edit(&ui, optional, "hide").is_none());
    render("display")?;
    click("quick-star-display_brightness/internal")?;
    render("display")?;
    assert!(!visible("display_brightness/internal"));
    click("quick-star-display_brightness/internal")?;
    render("gpu")?;
    click("quick-star-gpu_switch/")?;
    render("gpu")?;
    assert!(ui.get_data().graphics.shortcut.hidden);
    assert_eq!(ui.get_data().graphics.choices.row_count(), 4);
    click("quick-star-gpu_switch/")?;
    render("overview")?;
    assert!(visible("display_brightness/internal") && visible("gpu_switch/"));
    assert_eq!(ui.get_home_visible().row_count(), 6);

    // The last hidden shortcut must leave a direct route back to the editor.
    render("shortcuts")?;
    for remaining in (0..ui.get_home_visible().row_count()).rev() {
        let item = ui.get_home_visible().row_data(0).unwrap();
        click(&format!("shortcut-toggle-{}", item.key))?;
        render("shortcuts")?;
        assert_eq!(ui.get_home_visible().row_count(), remaining);
    }
    render("overview")?;
    assert_eq!(ui.get_data().usage.row_count(), 0);
    click("restore-shortcuts")?;
    assert_eq!(ui.get_page(), "shortcuts");
    render("shortcuts")?;
    click("shortcut-show-all")?;
    render("overview")?;
    assert_eq!(ui.get_home_visible().row_count(), 7);
    assert!(
        ui.get_home_visible()
            .iter()
            .any(|item| item.kind == "display_panel_overdrive")
    );
    assert!(runtime.find_by_id(window, "restore-shortcuts").is_err());

    render("share")?;
    ui.set_share_editing(true);
    assert!(ui.get_lock_shortcuts());
    ui.set_share_editing(false);
    ui.set_share_options(ShareOptions {
        die: "A".into(),
        ..Default::default()
    });
    assert!(ui.get_lock_shortcuts());
    ui.set_share_options(Default::default());
    assert!(!ui.get_lock_shortcuts());
    render("updates")?;
    ui.set_proxy_draft(EXAMPLE_PROXY.into());
    assert!(ui.get_lock_shortcuts());
    ui.set_proxy_draft(ui.get_http_proxy());
    assert!(!ui.get_lock_shortcuts());

    let requests = Rc::new(Cell::new(0));
    let count = requests.clone();
    ui.on_recover_settings(move || count.set(count.get() + 1));
    ui.set_settings_failed(true);
    render("settings")?;
    click("settings-recover")?;
    runtime.render(window)?;
    assert_eq!(requests.get(), 0);
    click("settings-recover")?;
    assert_eq!(requests.get(), 1);
    Ok(())
}

pub(super) fn tray_preferences_and_compact_layout(runtime: &SnapshotRuntime) -> TestResult {
    use std::{cell::Cell, rc::Rc};
    let (mut state, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut state, &mut history, false);
    let ui = view::new_flyout()?;
    let window = ui.window();
    ui.set_tray(true);
    runtime.set_size(window, (360, 498), 1.)?;
    let find = |id| runtime.find_by_id(window, id);
    office_rule(&mut state, false);
    view::render(&ui, &state, "overview", &history, 1);
    runtime.render(window)?;
    let bar = find("quick-automation")?;
    assert!(find("quick-resume").is_err());
    assert!(bar.bounds().y > find("quick-mode-balanced")?.bounds().y);
    let managed = Rc::new(Cell::new(false));
    let flag = managed.clone();
    ui.on_navigate(move |page| flag.set(page == "automation"));
    runtime.click(&bar)?;
    assert!(managed.get());
    office_rule(&mut state, true);
    view::render(&ui, &state, "overview", &history, 1);
    runtime.render(window)?;
    let resume = Rc::new(Cell::new(false));
    let flag = resume.clone();
    ui.on_adjust(move |token| {
        let action: core::Action = serde_json::from_str(&token).unwrap();
        flag.set(matches!(action, core::Action::Automation { command } if command == "resume"));
    });
    runtime.click(&find("quick-resume")?)?;
    assert!(resume.get());
    fixture::local_rog(&mut state);
    ui.set_can_elevate_controls(true);
    runtime.set_size(window, (360, 498), 1.)?;
    view::render(&ui, &state, "overview", &history, 1);
    runtime.render(window)?;
    let height = ui.get_panel_height();
    assert!((218.0..330.0).contains(&height));
    runtime.set_size(window, (360, height.round() as u32), 1.)?;
    runtime.render(window)?;
    assert!(find("quick-automation").is_err());
    let share = find("footer-share")?.bounds();
    assert!(share.y + share.height <= height && share.width > 55.);
    assert!(find("footer-diagnostics").is_ok());
    assert!(find("footer-monitoring").is_err());

    ui.set_undo_change(brightness_change());
    let undone = Rc::new(Cell::new(false));
    let flag = undone.clone();
    ui.on_undo_level(move || flag.set(true));
    runtime.render(window)?;
    runtime.click(&find("undo-level")?)?;
    assert!(undone.get());
    ui.set_undo_change(Default::default());

    ui.set_page("settings".into());
    runtime.set_size(window, (360, 498), 1.)?;
    let weak = ui.as_weak();
    ui.on_configure(move |key, value| {
        assert_eq!(key, "launch_at_login");
        weak.unwrap().set_launch_at_login(value == "true");
    });
    for expected in [true, false] {
        runtime.render(window)?;
        runtime.click(&find("launch-at-login")?)?;
        assert_eq!(ui.get_launch_at_login(), expected);
        assert!(!ui.get_start_minimized());
    }
    let weak = ui.as_weak();
    ui.on_navigate(move |page| weak.unwrap().set_page(page));
    runtime.render(window)?;
    let about = find("settings-about")?;
    assert!(about.bounds().y + about.bounds().height < 498.);
    runtime.click(&about)?;
    assert_eq!(ui.get_page(), "about");
    Ok(())
}

pub(super) fn selected_presets_stand_out_in_both_themes(runtime: &SnapshotRuntime) -> TestResult {
    // Sample the indicator and its surrounding fill, away from font-dependent glyphs.
    fn luminance(rgb: &[u8]) -> f64 {
        let linear = |channel: u8| {
            let c = f64::from(channel) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
    }

    let (mut rog, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut rog, &mut history, false);
    for theme in ["dark", "light"] {
        let ui = view::new_flyout()?;
        ui.set_theme(theme.into());
        runtime.set_size(ui.window(), (360, 498), 1.0)?;
        view::render(&ui, &rog, "overview", &history, 1);
        let frame = runtime.render(ui.window())?;
        let mode_fill = |id: &str| -> Result<f64, Box<dyn std::error::Error>> {
            let bounds = runtime.find_by_id(ui.window(), id)?.bounds();
            let x = bounds.x.round() as usize + 14;
            let y = bounds.y.round() as usize + 8;
            Ok(luminance(
                &frame.rgba8()[(y * frame.width() as usize + x) * 4..],
            ))
        };
        let (selected, other) = (
            mode_fill("quick-mode-balanced")?,
            mode_fill("quick-mode-quiet")?,
        );
        let ratio = (selected.max(other) + 0.05) / (selected.min(other) + 0.05);
        assert!(ratio >= 3.0, "{theme} mode fill contrast {ratio:.2}");
        for id in ["quick-gpu-hybrid", "quick-keyboard_backlight-2"] {
            let bounds = runtime.find_by_id(ui.window(), id)?.bounds();
            let x = (bounds.x + bounds.width / 2.0).round() as usize;
            let y = (bounds.y + bounds.height).round() as usize - 5;
            let offset = (y * frame.width() as usize + x) * 4;
            let mark = luminance(&frame.rgba8()[offset..]);
            let fill = luminance(&frame.rgba8()[offset + 14 * 4..]);
            let ratio = (mark.max(fill) + 0.05) / (mark.min(fill) + 0.05);
            assert!(ratio >= 3.0, "{theme} {id} indicator contrast {ratio:.2}");
        }
    }
    Ok(())
}

pub(super) fn home_controls_respect_device_and_state(runtime: &SnapshotRuntime) -> TestResult {
    use crate::core::{Action, Capability, Change, Snapshot, Status};
    use serde_json::json;
    use slint::platform::Key;
    use std::{cell::RefCell, rc::Rc};

    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.0)?;
    let changes = Rc::new(RefCell::new(Vec::new()));
    let log = changes.clone();
    ui.on_adjust(move |token| {
        let Action::Set { change } = serde_json::from_str(&token).unwrap() else {
            panic!("Expected a setting to preview")
        };
        log.borrow_mut().push(change);
    });
    let find = |id| runtime.find_by_id(window, id);
    let expect = |kind: &str, device: &str, value| {
        assert_eq!(
            changes.take(),
            [Change {
                kind: kind.into(),
                device: Some(device.into()),
                value,
            }]
        );
    };

    let (mut rog, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut rog, &mut history, false);
    // The midpoint must land on an advertised step, even on a sparse panel.
    rog.capabilities
        .iter_mut()
        .find(|c| c.kind == "display_brightness")
        .unwrap()
        .choices = ["10", "40", "75"].map(str::to_owned).into();
    let show = |state: &Snapshot| -> TestResult {
        view::render(&ui, state, "overview", &history, 1);
        runtime.render(window)?;
        Ok(())
    };
    show(&rog)?;
    let click = |id| runtime.click(&find(id)?);
    ui.on_locate(|kind, device| {
        assert_eq!(kind, "display_brightness");
        assert_eq!(device, "internal");
    });
    ui.on_navigate(|page| assert_eq!(page, "battery"));
    click("battery-details")?;
    click("quick-details-display_brightness")?;
    click("quick-mode-quiet")?;
    expect("performance_profile", "system", json!("quiet"));
    click("quick-gpu-eco")?;
    expect("gpu_switch", "system", json!("eco"));
    click("quick-display_refresh_rate-0")?;
    expect("display_refresh_rate", "internal", json!(60));
    click("quick-battery_charge_limit-0")?;
    expect("battery_charge_limit", "BAT0", json!(60));
    click("quick-keyboard_backlight-0")?;
    expect("keyboard_backlight", "keyboard", json!(0));

    // Start at a committed value. Moving focus never sends a request, even
    // for a reversible control. Enter or Space submits the focused choice.
    let choose = |id, motion: Key, activate: Key| -> TestResult {
        click(id)?;
        runtime.press_key(window, motion)?;
        runtime.render(window)?;
        assert!(changes.borrow().is_empty(), "{id}");
        runtime.press_key(window, activate)?;
        Ok(())
    };
    choose("quick-mode-balanced", Key::LeftArrow, Key::Return)?;
    expect("performance_profile", "system", json!("quiet"));
    choose("quick-gpu-hybrid", Key::Home, Key::Space)?;
    expect("gpu_switch", "system", json!("eco"));
    choose("quick-keyboard_backlight-2", Key::End, Key::Return)?;
    expect("keyboard_backlight", "keyboard", json!(3));

    let slider = find("quick-brightness")?;
    let bounds = slider.bounds();
    let end = slint::LogicalPosition::new(bounds.x + bounds.width - 4., bounds.y + 12.);
    runtime.press(&slider)?;
    runtime.render(window)?;
    assert!(find("level-drag").is_ok() && ui.get_lock_navigation());
    for key in [Key::Return, Key::Space] {
        runtime.press_key(window, key)?;
        assert!(changes.borrow().is_empty());
    }
    runtime.shortcut(window, &[Key::Control], 'k')?;
    assert_eq!(ui.get_page(), "overview");
    runtime.press_key(window, Key::Escape)?;
    runtime.move_pointer(window, end)?;
    runtime.release(&slider)?;
    assert!(changes.borrow().is_empty() && !ui.get_lock_navigation());
    assert!(find("level-drag").is_err());

    // Refreshing an unchanged display should not interrupt a drag. An
    // external adjustment invalidates the original before/after pair.
    runtime.press(&slider)?;
    show(&rog)?;
    assert!(ui.get_level_draft().dragging);
    let mut changed = rog.clone();
    changed
        .capabilities
        .iter_mut()
        .find(|cap| cap.kind == "display_brightness")
        .unwrap()
        .current = json!(10);
    show(&changed)?;
    assert!(ui.get_level_draft().kind.is_empty());
    runtime.move_pointer(window, end)?;
    runtime.release(&slider)?;
    assert!(changes.borrow().is_empty());
    show(&rog)?;
    runtime.press(&slider)?;
    assert!(find("level-keyboard").is_err());
    assert!(changes.borrow().is_empty());
    runtime.release(&slider)?;
    expect("display_brightness", "internal", json!(40));
    runtime.key_down(window, slint::platform::Key::Home)?;
    assert!(changes.borrow().is_empty());
    runtime.key_up(window, slint::platform::Key::Home)?;
    assert!(find("level-keyboard").is_ok());
    assert!(find("quick-monitor").is_err());
    ui.set_undo_change(brightness_change());
    ui.on_undo_level(|| panic!("A keyboard draft must hide the previous undo"));
    runtime.shortcut(window, &[Key::Control], 'z')?;
    assert!(find("level-keyboard").is_ok());
    ui.set_undo_change(Default::default());
    assert!(changes.borrow().is_empty());
    runtime.press_key(window, slint::platform::Key::Escape)?;
    assert!(find("level-keyboard").is_err() && find("quick-monitor").is_ok());
    runtime.press_key(window, slint::platform::Key::Return)?;
    assert!(changes.borrow().is_empty());
    runtime.press_key(window, slint::platform::Key::Home)?;
    runtime.press_key(window, slint::platform::Key::Return)?;
    expect("display_brightness", "internal", json!(10));
    runtime.press_key(window, Key::Home)?;
    assert!(ui.get_lock_navigation());
    changed
        .capabilities
        .retain(|cap| cap.kind != "display_brightness");
    show(&changed)?;
    assert!(!ui.get_lock_navigation() && ui.get_level_draft().kind.is_empty());
    show(&rog)?;
    let slider = find("quick-brightness")?;
    runtime.press(&slider)?;
    runtime.press_key(window, Key::Escape)?;
    runtime.release(&slider)?;
    rog.capabilities
        .iter_mut()
        .find(|c| c.kind == "display_brightness")
        .unwrap()
        .current = json!(37);
    show(&rog)?;
    runtime.press_key(window, slint::platform::Key::RightArrow)?;
    runtime.press_key(window, slint::platform::Key::Return)?;
    expect("display_brightness", "internal", json!(40));
    runtime.press_key(window, slint::platform::Key::LeftArrow)?;
    runtime.press_key(window, slint::platform::Key::Return)?;
    expect("display_brightness", "internal", json!(10));

    // A midpoint click is halfway through the writable range, not halfway
    // through a list of steps concentrated at its lower end.
    let mut sparse = rog.clone();
    let index = sparse
        .capabilities
        .iter()
        .position(|cap| cap.kind == "display_brightness")
        .unwrap();
    sparse.capabilities[index].choices = ["10", "18", "21", "40", "75"].map(str::to_owned).into();
    show(&sparse)?;
    click("quick-brightness")?;
    expect("display_brightness", "internal", json!(40));
    for (current, wrong, right, target) in [
        (6, Key::LeftArrow, Key::RightArrow, 10),
        (80, Key::RightArrow, Key::LeftArrow, 75),
    ] {
        sparse.capabilities[index].current = json!(current);
        show(&sparse)?;
        runtime.press_key(window, wrong)?;
        runtime.press_key(window, Key::Return)?;
        assert!(changes.borrow().is_empty());
        runtime.press_key(window, right)?;
        runtime.press_key(window, Key::Return)?;
        expect("display_brightness", "internal", json!(target));
    }
    sparse.capabilities[index].choices = (0..=10).map(|i| (10 + i * 9).to_string()).collect();
    sparse.capabilities[index].current = json!(37);
    show(&sparse)?;
    runtime.press_key(window, Key::PageUp)?;
    runtime.press_key(window, Key::Return)?;
    expect("display_brightness", "internal", json!(46));
    runtime.press_key(window, Key::LeftArrow)?;
    runtime.press_key(window, Key::RightArrow)?;
    runtime.render(window)?;
    assert!(find("level-keyboard").is_err());
    runtime.press_key(window, Key::Return)?;
    assert!(changes.borrow().is_empty());
    show(&rog)?;

    let pages = Rc::new(RefCell::new(Vec::new()));
    let log = pages.clone();
    ui.on_navigate(move |page| log.borrow_mut().push(page.to_string()));
    click("quick-details-gpu")?;
    click("quick-monitor")?;
    click("footer-share")?;
    assert_eq!(pages.take(), ["gpu", "monitoring", "share"]);
    assert!(changes.borrow().is_empty());

    ui.set_activity(Activity::Preview);
    let weak = ui.as_weak();
    ui.on_back(move || weak.unwrap().set_activity(Activity::Idle));
    runtime.render(window)?;
    for id in ["quick-mode-quiet", "quick-gpu-eco", "quick-brightness"] {
        assert!(!find(id)?.is_enabled(), "{id}");
    }
    click("cancel-request")?;
    assert!(!ui.get_busy());
    for phase in [
        Activity::Apply,
        Activity::Authorize,
        Activity::Start,
        Activity::Install,
    ] {
        ui.set_activity(phase);
        runtime.render(window)?;
        assert!(find("cancel-request").is_err());
    }
    ui.set_activity(Activity::Idle);
    rog.capabilities.push(Capability {
        kind: "gpu_pending".into(),
        status: Status::Blocked,
        current: json!("discrete"),
        reboot: true,
        ..Default::default()
    });
    show(&rog)?;
    assert!(find("quick-gpu-eco").is_err());
    rog.capabilities.pop();
    rog.service = "local".into();
    rog.simulated = false;
    let log = pages.clone();
    ui.on_start_service(move || log.borrow_mut().push("start".into()));
    let log = pages.clone();
    ui.on_rescan(move || log.borrow_mut().push("probe".into()));
    ui.set_can_start_service(true);
    show(&rog)?;
    assert!(find("quick-mode-quiet").is_err() && find("quick-gpu-eco").is_err());
    click("quick-details-gpu")?;
    assert_eq!(pages.take(), ["gpu"]);
    view::render(&ui, &rog, "gpu", &history, 1);
    runtime.render(window)?;
    assert!(find("start-service").is_err() && find("authorize-graphics").is_err());
    click("recover-graphics")?;
    assert_eq!(pages.take(), ["start"]);
    ui.set_can_start_service(false);
    runtime.render(window)?;
    click("recover-graphics")?;
    assert_eq!(pages.take(), ["probe"]);
    assert!(changes.borrow().is_empty());

    fixture::local_rog(&mut rog);
    ui.set_can_elevate_controls(true);
    show(&rog)?;
    click("quick-details-gpu")?;
    assert_eq!(pages.take(), ["gpu"]);
    view::render(&ui, &rog, "gpu", &history, 1);
    runtime.render(window)?;
    let requested = Rc::new(std::cell::Cell::new(false));
    let flag = requested.clone();
    ui.on_authorize_controls(move || flag.set(true));
    assert!(find("recover-graphics").is_err());
    click("authorize-graphics")?;
    assert!(requested.get() && changes.borrow().is_empty());
    ui.set_can_elevate_controls(false);

    let (mut thinkpad, _) = fixture::sample()?;
    fixture::thinkpad(&mut thinkpad);
    show(&thinkpad)?;
    click("quick-battery_charge_threshold-0")?;
    expect("battery_charge_threshold", "BAT0", json!([40, 60]));
    click("quick-display_privacy_guard-0")?;
    expect("display_privacy_guard", "internal", json!(true));

    let (mut board, _) = fixture::sample()?;
    fixture::strix(&mut board);
    show(&board)?;
    click("quick-fan_curve-chassis-fan-1")?;
    expect("fan_curve", "chassis-fan-1", json!("airflow"));
    click("quick-pump_mode-aio-pump")?;
    expect("pump_mode", "aio-pump", json!("boost"));
    click("quick-rgb_color-1")?;
    expect("rgb_color", "motherboard", json!("#E5B567"));
    choose("quick-rgb_color-0", Key::RightArrow, Key::Space)?;
    expect("rgb_color", "motherboard", json!("#E5B567"));

    // The precision editor must also step from an off-grid reading. It
    // cannot pretend that the first advertised level is the current one.
    sparse.capabilities[index].choices = ["10", "18", "21", "40", "75"].map(str::to_owned).into();
    view::render(&ui, &sparse, "display", &history, 1);
    let draft = editor::Draft::open(
        &ui,
        &sparse,
        Action::Set {
            change: Change {
                kind: "display_brightness".into(),
                device: Some("internal".into()),
                value: json!(null),
            },
        },
    )?;
    runtime.render(window)?;
    assert_eq!(ui.get_edit_fields().selection, -1);
    assert!(!find("editor-preview")?.is_enabled());
    click("level-down")?;
    assert_eq!(ui.get_edit_fields().selection, 2);
    click("level-up")?;
    assert!(matches!(draft.action(&ui.get_edit_fields(), &sparse)?,
        Action::Set { change } if change.value == 40));
    assert!(changes.borrow().is_empty());
    Ok(())
}

pub(super) fn recover_controls(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    use std::{cell::RefCell, rc::Rc};
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let actions = Rc::new(RefCell::new(Vec::new()));
    let log = actions.clone();
    ui.on_navigate(move |page| log.borrow_mut().push(page.to_string()));
    let log = actions.clone();
    ui.on_rescan(move || log.borrow_mut().push("scan".to_owned()));
    let log = actions.clone();
    ui.on_start_service(move || log.borrow_mut().push("start".to_owned()));
    ui.on_adjust(|_| panic!("Recovery links cannot apply hardware changes"));
    ui.on_submit(|_| panic!("Recovery links cannot apply settings"));
    let find = |name| runtime.find_by_id(window, name);
    let (mut state, history) = fixture::sample()?;
    let show = |state: &core::Snapshot| {
        view::render(&ui, state, "overview", &history, 1);
        runtime.render(window).map(|_| ())
    };
    state.capabilities.clear();
    show(&state)?;
    runtime.click(&find("check-support")?)?;
    runtime.click(&find("scan-controls")?)?;
    runtime.press_key(window, Key::F5)?;
    assert_eq!(actions.take(), ["diagnostics", "scan", "scan"]);
    ui.set_activity(Activity::Refresh);
    runtime.press_key(window, Key::F5)?;
    ui.set_activity(Activity::Idle);
    assert!(actions.borrow().is_empty());

    state.capabilities.push(core::Capability {
        id: "mock.touchpad".into(),
        kind: "touchpad".into(),
        device: "touchpad".into(),
        current: true.into(),
        status: core::Status::Available,
        readable: true,
        writable: true,
        verified: true,
        ..Default::default()
    });
    show(&state)?;
    assert!(find("scan-controls").is_err());
    runtime.click(&find("available-input")?)?;
    assert_eq!(actions.take(), ["input"]);

    ui.set_can_start_service(true);
    state.service = "local".into();
    state.simulated = false;
    show(&state)?;
    assert_eq!(ui.get_access_targets(), "Input");
    assert!(find("available-input").is_err());
    runtime.click(&find("start-service")?)?;
    assert_eq!(actions.take(), ["start"]);
    state.capabilities[0].status = core::Status::DriverMissing;
    show(&state)?;
    assert!(ui.get_access_targets().is_empty());
    ui.set_online(false);
    runtime.render(window)?;
    runtime.press_key(window, Key::F5)?;
    assert_eq!(actions.take(), ["scan"]);
    ui.set_connecting(true);
    runtime.render(window)?;
    assert!(find("start-service").is_err() && find("retry-connection").is_err());
    Ok(())
}
