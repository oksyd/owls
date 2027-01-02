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
    check_row(3)?;
    for index in 4..=last {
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
    // A poll can reuse the same editor row for a different fan header.
    let mut board = snapshot.clone();
    fixture::strix(&mut board);
    for action in ["toggle", "down"] {
        view::render(&ui, &board, "shortcuts", &history, 1);
        runtime.render(window)?;
        let control =
            |fan: &str| runtime.find_by_id(window, &format!("shortcut-{action}-fan_curve/{fan}"));
        runtime.press(&control("cpu-fan")?)?;
        board.capabilities.reverse();
        view::render(&ui, &board, "shortcuts", &history, 1);
        runtime.render(window)?;
        runtime.release(&control("chassis-fan-1")?)?;
        assert_eq!(ui.get_home_order().row_count(), 0);
        assert_eq!(ui.get_home_undo().row_count(), 0);
        board.capabilities.reverse();
    }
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
    click("tool-page-shortcuts")?;
    assert_eq!(ui.get_page(), "shortcuts");
    render("shortcuts")?;
    assert_eq!(ui.get_home_visible().row_count(), 5);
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
    click("shortcut-top-gpu_switch/")?;
    render("shortcuts")?;
    assert_eq!(
        ui.get_home_visible().row_data(0).unwrap().kind,
        "gpu_switch"
    );
    click("shortcut-toggle-gpu_switch/")?;
    render("overview")?;
    assert_eq!(ui.get_home_undo().row_count(), 0);
    assert_eq!(ui.get_home_redo().row_count(), 0);
    assert!(runtime.find_by_id(window, "quick-open-gpu").is_err());
    assert_eq!(ui.get_home_visible().row_count(), 4);
    render("gpu")?;
    assert_eq!(ui.get_page(), "gpu");
    assert_eq!(ui.get_data().graphics.choices.row_count(), 4);
    render("shortcuts")?;
    click("shortcut-reset")?;
    render("shortcuts")?;
    assert_eq!(ui.get_home_visible().row_count(), 5);
    click("shortcut-undo")?;
    render("shortcuts")?;
    assert_eq!(ui.get_home_visible().row_count(), 4);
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
    assert_eq!(ui.get_home_visible().row_count(), 4);
    assert_eq!(ui.get_home_undo().row_count(), 0);
    click("shortcut-reset")?;
    render("overview")?;
    assert_eq!(ui.get_home_visible().row_count(), 5);
    assert_eq!(ui.get_home_undo().row_count(), 0);
    assert_eq!(
        ui.get_home_visible().row_data(0).unwrap().kind,
        "performance_profile"
    );
    assert!(runtime.find_by_id(window, "quick-open-gpu").is_ok());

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
    // The pointer must not undo a keyboard change made during the press.
    let star = || runtime.find_by_id(window, "quick-star-display_panel_overdrive/internal");
    runtime.press(&star()?)?;
    runtime.shortcut(window, &[slint::platform::Key::Control], 'd')?;
    render("all")?;
    runtime.release(&star()?)?;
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
    assert_eq!(ui.get_home_visible().row_count(), 5);

    // The last hidden shortcut must leave a direct route back to the editor.
    render("shortcuts")?;
    for remaining in (0..ui.get_home_visible().row_count()).rev() {
        let item = ui.get_home_visible().row_data(0).unwrap();
        click(&format!("shortcut-toggle-{}", item.key))?;
        render("shortcuts")?;
        assert_eq!(ui.get_home_visible().row_count(), remaining);
    }
    render("overview")?;
    assert!(runtime.find_by_id(window, "monitoring-usage").is_err());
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
    ui.set_share_options(ShareOptions {
        die: "A".into(),
        ..Default::default()
    });
    assert!(ui.get_lock_shortcuts());
    ui.set_share_editing(false);
    assert!(!ui.get_lock_shortcuts());
    ui.set_share_options(Default::default());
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
    assert!((180.0..265.0).contains(&height));
    runtime.set_size(window, (360, height.round() as u32), 1.)?;
    runtime.render(window)?;
    assert!(find("quick-automation").is_err());
    let share = find("footer-share")?.bounds();
    assert!(share.y + share.height <= height && share.width >= 34. && share.height >= 32.);
    assert!(find("footer-diagnostics").is_err());
    let tools = find("footer-all")?.bounds();
    assert!(tools.width > share.width);
    assert!(find("footer-monitoring").is_err());

    ui.set_undo_change(brightness_change());
    let undone = Rc::new(Cell::new(false));
    let flag = undone.clone();
    ui.on_undo_level(move || flag.set(true));
    runtime.render(window)?;
    assert_eq!(ui.get_panel_height(), height);
    assert_eq!(find("footer-share")?.bounds(), share);
    assert_eq!(find("footer-all")?.bounds(), tools);
    runtime.click(&find("undo-level")?)?;
    assert!(undone.get());
    ui.set_undo_change(Default::default());

    // The compact acknowledgement follows the actual refresh rate even
    // when the requested preset is unchanged.
    let rate = |reported: &str| ChangeReport {
        status: "verified".into(),
        entries: model([ChangeLine {
            kind: "display_refresh_rate".into(),
            status: "verified".into(),
            requested: "60 Hz".into(),
            reported: reported.into(),
            ..Default::default()
        }]),
        ..Default::default()
    };
    ui.set_message("verified".into());
    receipt::record(&ui, rate("60.00 Hz"));
    let first = runtime.render(window)?;
    receipt::record(&ui, rate("59.94 Hz"));
    let second = runtime.render(window)?;
    assert!(first.rgba8() != second.rgba8());
    assert_eq!(find("footer-all")?.bounds(), tools);
    assert_eq!(ui.get_panel_height(), height);
    runtime.click(&find("open-result")?)?;
    assert!(ui.get_showing_result());
    ui.set_result_view(ResultView::Closed);
    ui.set_message("".into());

    ui.set_page("settings".into());
    runtime.set_size(window, (360, 498), 1.)?;
    ui.set_admin_startup_available(false);
    runtime.render(window)?;
    assert!(find("run-as-admin").is_err());
    ui.set_admin_startup_available(true);
    assert!(!ui.get_run_as_admin());
    let weak = ui.as_weak();
    ui.on_configure(move |key, value| {
        let enabled = value.parse().unwrap();
        match key.as_str() {
            "launch_at_login" => weak.unwrap().set_launch_at_login(enabled),
            "run_as_admin" => weak.unwrap().set_run_as_admin(enabled),
            _ => panic!("Unexpected preference {key}"),
        }
    });
    for expected in [true, false] {
        runtime.render(window)?;
        runtime.click(&find("launch-at-login")?)?;
        assert_eq!(ui.get_launch_at_login(), expected);
        assert_ne!(ui.get_run_as_admin(), expected);
        runtime.click(&find("run-as-admin")?)?;
        assert_eq!(ui.get_run_as_admin(), expected);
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
        runtime.render(ui.window())?;
        let height = ui.get_panel_height();
        assert!(height < 320., "Default controls should fit a short panel");
        runtime.set_size(ui.window(), (360, height.round() as u32), 1.)?;
        let frame = runtime.render(ui.window())?;
        let last = runtime
            .find_by_id(ui.window(), "quick-open-keyboard_backlight")?
            .bounds();
        let tools = runtime.find_by_id(ui.window(), "footer-all")?.bounds();
        assert!(last.y + last.height <= tools.y && tools.y + tools.height <= height);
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
        for (row, id) in [
            ("quick-open-gpu", "quick-gpu-hybrid"),
            (
                "quick-open-keyboard_backlight",
                "quick-keyboard_backlight-2",
            ),
        ] {
            runtime.click(&runtime.find_by_id(ui.window(), row)?)?;
            let frame = runtime.render(ui.window())?;
            assert_eq!(ui.get_panel_height(), height);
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
    // A click that started on the current mode cannot reapply it if a
    // different app changes modes while the pointer is held.
    let balanced = find("quick-mode-balanced")?;
    runtime.press(&balanced)?;
    let mut updated = rog.clone();
    updated
        .capabilities
        .iter_mut()
        .find(|c| c.kind == "performance_profile")
        .unwrap()
        .current = json!("quiet");
    show(&updated)?;
    runtime.release(&balanced)?;
    assert!(changes.borrow().is_empty());
    show(&rog)?;
    click("quick-mode-balanced")?;
    runtime.press_key(window, Key::LeftArrow)?;
    for key in [Key::Space, Key::Return] {
        runtime.shortcut(window, &[Key::Control], key)?;
    }
    assert!(changes.borrow().is_empty());
    runtime.press_key(window, Key::Return)?;
    expect("performance_profile", "system", json!("quiet"));
    // A poll keeps an open selector on the same device. Only one can be
    // active, and backing out never submits a change or leaves the tray.
    assert!(find("quick-gpu-hybrid").is_err());
    for key in [Key::LeftArrow, Key::Home] {
        click("quick-open-gpu")?;
        runtime.render(window)?;
        runtime.press_key(window, Key::LeftArrow)?;
        runtime.shortcut(window, &[Key::Alt], key)?;
        runtime.render(window)?;
        assert!(ui.get_picker().is_empty());
        assert_eq!(ui.get_page(), "overview");
        assert!(changes.borrow().is_empty());
    }
    click("quick-open-gpu")?;
    show(&rog)?;
    assert!(find("quick-gpu-hybrid").is_ok());
    runtime.press_key(window, 'g')?;
    assert_eq!(ui.get_page(), "overview");
    click("quick-open-keyboard_backlight")?;
    runtime.render(window)?;
    assert!(find("quick-gpu-hybrid").is_err());
    assert!(find("quick-keyboard_backlight-2").is_ok());
    runtime.press_key(window, Key::Escape)?;
    runtime.render(window)?;
    assert!(ui.get_picker().is_empty());
    runtime.press_key(window, Key::Return)?;
    runtime.render(window)?;
    assert!(find("quick-keyboard_backlight-2").is_ok());
    runtime.press_key(window, Key::LeftArrow)?;
    runtime.render(window)?;
    assert!(changes.borrow().is_empty());
    runtime.press_key(window, Key::Return)?;
    expect("keyboard_backlight", "keyboard", json!(1));
    assert!(ui.get_picker().is_empty());
    click("quick-open-keyboard_backlight")?;
    let mut detached = rog.clone();
    detached
        .capabilities
        .retain(|c| c.kind != "keyboard_backlight");
    show(&detached)?;
    assert!(ui.get_picker().is_empty());
    show(&rog)?;
    assert!(find("quick-keyboard_backlight-2").is_err());
    assert!(changes.borrow().is_empty());
    // A pointer-opened selector must own the next keystroke, even when
    // a different group had keyboard focus before it opened.
    click("quick-mode-balanced")?;
    click("quick-open-gpu")?;
    runtime.render(window)?;
    runtime.press_key(window, Key::LeftArrow)?;
    runtime.render(window)?;
    assert!(changes.borrow().is_empty());
    runtime.press_key(window, Key::Return)?;
    expect("gpu_switch", "system", json!("eco"));
    click("quick-open-gpu")?;
    click("quick-gpu-eco")?;
    expect("gpu_switch", "system", json!("eco"));
    assert!(find("quick-display_refresh_rate-0").is_err());
    let pinned = view::shortcuts::edit(&ui, "display_refresh_rate/internal", "show").unwrap();
    assert!(view::shortcuts::install(&ui, &pinned));
    show(&rog)?;
    // The same number of buttons can represent different commands after
    // a display mode change. Never let a held press target a new refresh rate.
    click("quick-open-display_refresh_rate")?;
    let mut changed_rates = rog.clone();
    changed_rates
        .capabilities
        .iter_mut()
        .find(|c| c.kind == "display_refresh_rate")
        .unwrap()
        .choices[1] = "144".into();
    show(&changed_rates)?;
    assert!(ui.get_picker().is_empty());
    assert!(changes.borrow().is_empty());
    show(&rog)?;
    click("quick-open-display_refresh_rate")?;
    click("quick-display_refresh_rate-0")?;
    expect("display_refresh_rate", "internal", json!(60));
    click("quick-open-battery_charge_limit")?;
    click("quick-battery_charge_limit-0")?;
    expect("battery_charge_limit", "BAT0", json!(60));
    click("quick-open-keyboard_backlight")?;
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
    click("quick-open-gpu")?;
    choose("quick-gpu-hybrid", Key::Home, Key::Space)?;
    expect("gpu_switch", "system", json!("eco"));
    click("quick-open-keyboard_backlight")?;
    choose("quick-keyboard_backlight-2", Key::End, Key::Return)?;
    expect("keyboard_backlight", "keyboard", json!(3));

    let slider = find("quick-brightness")?;
    let bounds = slider.bounds();
    let end = slint::LogicalPosition::new(bounds.x + bounds.width - 4., bounds.y + 12.);
    runtime.press(&slider)?;
    runtime.render(window)?;
    assert!(find("level-drag").is_ok() && ui.get_lock_navigation());
    assert!(!find("quick-edit-brightness")?.is_enabled());
    for key in [Key::Return, Key::Space] {
        runtime.press_key(window, key)?;
        assert!(changes.borrow().is_empty());
    }
    runtime.shortcut(window, &[Key::Control], 'k')?;
    runtime.press_key(window, 'g')?;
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
    assert!(find("footer-all").is_err());
    ui.set_undo_change(brightness_change());
    ui.on_undo_level(|| panic!("A keyboard draft must hide the previous undo"));
    runtime.shortcut(window, &[Key::Control], 'z')?;
    assert!(find("level-keyboard").is_ok());
    ui.set_undo_change(Default::default());
    assert!(changes.borrow().is_empty());
    runtime.press_key(window, slint::platform::Key::Escape)?;
    assert!(find("level-keyboard").is_err() && find("footer-all").is_ok());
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
    click("quick-open-gpu")?;
    click("quick-details-gpu")?;
    click("footer-share")?;
    assert!(find("quick-monitor").is_err());
    click("footer-all")?;
    view::render(&ui, &rog, "all", &history, 1);
    runtime.render(window)?;
    click("tool-page-monitoring")?;
    assert_eq!(pages.take(), ["gpu", "share", "all", "monitoring"]);
    view::render(&ui, &rog, "monitoring", &history, 1);
    runtime.render(window)?;
    assert!(find("monitoring-usage").is_ok());
    show(&rog)?;
    assert!(changes.borrow().is_empty());

    ui.set_activity(Activity::Preview);
    let weak = ui.as_weak();
    ui.on_back(move || weak.unwrap().set_activity(Activity::Idle));
    runtime.render(window)?;
    for id in [
        "quick-mode-quiet",
        "quick-open-gpu",
        "quick-brightness",
        "quick-edit-brightness",
    ] {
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
    assert!(find("quick-open-gpu").is_err());
    rog.capabilities.pop();
    rog.service = "local".into();
    rog.simulated = false;
    let log = pages.clone();
    ui.on_start_service(move || log.borrow_mut().push("start".into()));
    let log = pages.clone();
    ui.on_rescan(move || log.borrow_mut().push("probe".into()));
    ui.set_can_start_service(true);
    show(&rog)?;
    assert!(find("quick-mode-quiet").is_err() && find("quick-open-gpu").is_err());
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

    // A command without readback starts on Back. Arrow keys can enter
    // the choices directly but only explicit activation sends a command.
    fixture::rog_backlight(&mut rog);
    show(&rog)?;
    click("quick-open-keyboard_backlight")?;
    runtime.render(window)?;
    runtime.press_key(window, Key::Return)?;
    assert!(ui.get_picker().is_empty() && changes.borrow().is_empty());
    runtime.render(window)?;
    for (key, level) in [
        (Key::RightArrow, 0),
        (Key::Home, 0),
        (Key::End, 3),
        (Key::Tab, 0),
    ] {
        click("quick-open-keyboard_backlight")?;
        runtime.render(window)?;
        runtime.press_key(window, key)?;
        runtime.render(window)?;
        assert!(changes.borrow().is_empty());
        runtime.press_key(window, Key::Return)?;
        expect("keyboard_backlight", "keyboard", json!(level));
        runtime.render(window)?;
    }

    let (mut thinkpad, _) = fixture::sample()?;
    fixture::thinkpad(&mut thinkpad);
    show(&thinkpad)?;
    click("quick-open-battery_charge_threshold")?;
    click("quick-battery_charge_threshold-0")?;
    expect("battery_charge_threshold", "BAT0", json!([40, 60]));
    let toggle = "quick-toggle-display_privacy_guard";
    let log = pages.clone();
    ui.on_locate(move |kind, device| log.borrow_mut().push(format!("{kind}/{device}")));
    click("quick-details-display_privacy_guard")?;
    assert_eq!(pages.take(), ["display_privacy_guard/internal"]);
    assert!(changes.borrow().is_empty());
    click(toggle)?;
    expect("display_privacy_guard", "internal", json!(true));
    assert!(ui.get_picker().is_empty());
    // A poll between press and release may change the desired action.
    // Never invert the new reading on behalf of a now-stale click.
    let privacy = thinkpad
        .capabilities
        .iter()
        .position(|c| c.kind == "display_privacy_guard")
        .unwrap();
    let control = find(toggle)?;
    runtime.press(&control)?;
    thinkpad.capabilities[privacy].current = json!(true);
    show(&thinkpad)?;
    runtime.release(&control)?;
    assert!(changes.borrow().is_empty());
    click(toggle)?;
    expect("display_privacy_guard", "internal", json!(false));
    ui.set_activity(Activity::Apply);
    runtime.render(window)?;
    assert!(!find(toggle)?.is_enabled());
    ui.set_activity(Activity::Idle);
    thinkpad.capabilities[privacy].current = serde_json::Value::Null;
    show(&thinkpad)?;
    assert!(find(toggle).is_err());
    assert!(find("quick-details-display_privacy_guard")?.is_enabled());

    let (mut board, _) = fixture::sample()?;
    fixture::strix(&mut board);
    show(&board)?;
    click("quick-fan_curve-chassis-fan-1")?;
    expect("fan_curve", "chassis-fan-1", json!("airflow"));
    click("quick-pump_mode-aio-pump")?;
    expect("pump_mode", "aio-pump", json!("boost"));
    click("quick-open-rgb_color")?;
    click("quick-rgb_color-1")?;
    expect("rgb_color", "motherboard", json!("#E5B567"));
    click("quick-open-rgb_color")?;
    // With no readback, focus starts on Back and every color is actionable.
    runtime.press_key(window, Key::Home)?;
    runtime.press_key(window, Key::RightArrow)?;
    runtime.render(window)?;
    assert!(changes.borrow().is_empty());
    runtime.press_key(window, Key::Space)?;
    expect("rgb_color", "motherboard", json!("#E5B567"));

    // The precision editor must also step from an off-grid reading. It
    // cannot pretend that the first advertised level is the current one.
    sparse.capabilities[index].choices = ["10", "18", "21", "40", "75"].map(str::to_owned).into();
    show(&sparse)?;
    let height = ui.get_panel_height();
    runtime.set_size(window, (360, height.round() as u32), 1.)?;
    runtime.render(window)?;
    click("quick-edit-brightness")?;
    let [change]: [Change; 1] = changes.take().try_into().unwrap();
    assert_eq!(change.device.as_deref(), Some("internal"));
    assert_eq!(change.kind, "display_brightness");
    assert!(change.value.is_null());
    let draft = editor::Draft::open(&ui, &sparse, Action::Set { change })?;
    runtime.render(window)?;
    assert_eq!(ui.get_panel_height(), height.max(280.));
    assert_eq!(ui.get_edit_fields().selection, -1);
    assert!(!find("editor-preview")?.is_enabled());
    runtime.type_text(window, "39")?;
    runtime.render(window)?;
    assert_eq!(ui.get_edit_fields().value, "39");
    assert!(!find("editor-preview")?.is_enabled());
    runtime.shortcut(window, &[Key::Control], 'a')?;
    runtime.type_text(window, "40")?;
    runtime.render(window)?;
    assert!(find("editor-preview")?.is_enabled());
    assert_eq!(ui.get_page(), "overview");
    click("level-down")?;
    assert_eq!(ui.get_edit_fields().selection, 2);
    click("level-up")?;
    assert!(matches!(draft.action(&ui.get_edit_fields(), &sparse)?,
        Action::Set { change } if change.value == 40));
    assert!(changes.borrow().is_empty());

    // The native opening transition must not drop focus or the selection.
    ui.set_editor("".into());
    ui.set_transitions(true);
    sparse.capabilities[index].current = json!(75);
    show(&sparse)?;
    click("quick-edit-brightness")?;
    let [change]: [Change; 1] = changes.take().try_into().unwrap();
    editor::Draft::open(&ui, &sparse, Action::Set { change })?;
    runtime.render(window)?;
    assert_eq!(ui.get_edit_fields().selection, 4);
    runtime.type_text(window, "18")?;
    runtime.render(window)?;
    assert_eq!(ui.get_edit_fields().value, "18");
    assert!(find("editor-preview")?.is_enabled());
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
