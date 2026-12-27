use super::TestResult;
use crate::*;

pub(super) fn browse_without_typing(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    let ui = view::new_flyout()?;
    let window = ui.window();
    ui.set_available_height(248.);
    runtime.set_size(window, (360, 248), 1.)?;
    let (mut state, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut state, &mut history, false);
    let weak = ui.as_weak();
    ui.on_navigate(move |page| weak.unwrap().set_page(page));
    ui.on_submit(|_| panic!("Browsing must not change a setting"));
    view::render(&ui, &state, "all", &history, 1);
    runtime.render(window)?;
    let select = |key: Key, page: &str| -> TestResult {
        runtime.press_key(window, key)?;
        runtime.render(window)?;
        assert_eq!(ui.get_tool_choice().page, page);
        assert!(ui.get_tool_query().is_empty());
        let hit = runtime.find_by_id(window, &format!("tool-page-{page}"))?;
        assert!(hit.is_visible(), "{page} is outside the panel");
        Ok(())
    };
    select(Key::DownArrow, "performance")?;
    select(Key::RightArrow, "gpu")?;
    select(Key::DownArrow, "battery")?;
    select(Key::End, "settings")?;
    assert!(ui.get_scroll_offset() > 0.);
    select(Key::LeftArrow, "shortcuts")?;
    select(Key::UpArrow, "share")?;
    select(Key::UpArrow, "monitoring")?;
    select(Key::Home, "performance")?;
    runtime.type_text(window, "240Hz")?;
    assert_eq!(
        ui.get_results().row_data(0).unwrap().kind,
        "display_refresh_rate"
    );
    runtime.press_key(window, Key::Escape)?;
    select(Key::DownArrow, "performance")?;
    select(Key::RightArrow, "gpu")?;
    runtime.press_key(window, Key::Return)?;
    assert_eq!(ui.get_page(), "gpu");
    Ok(())
}

pub(super) fn tool_search_routes_without_writing(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut state, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut state, &mut history, false);
    for cap in &mut state.capabilities {
        if matches!(
            cap.kind.as_str(),
            "display_refresh_rate" | "display_brightness"
        ) {
            cap.unit.clear();
        }
    }
    let weak = ui.as_weak();
    ui.on_navigate(move |page| weak.unwrap().set_page(page));
    let weak = ui.as_weak();
    ui.on_locate(move |kind, device| {
        let ui = weak.unwrap();
        ui.set_page(view::target_page(&kind).into());
        ui.set_target(Target { kind, device });
    });
    ui.on_submit(|_| panic!("A search must never submit a change"));
    ui.on_adjust(|_| panic!("A search must never adjust a device"));
    ui.on_back(|| panic!("Escape must clear the search before leaving"));
    let render = |page| {
        view::render(&ui, &state, page, &history, 1);
        runtime.render(window).map(|_| ())
    };
    // Typing on the idle tray moves focus immediately, even if the next
    // character arrives before the directory's first visible frame.
    for query in ["GPU", "240Hz"] {
        render("overview")?;
        runtime.type_text(window, query)?;
        assert_eq!(ui.get_page(), "all");
        assert_eq!(ui.get_tool_query(), query);
        render("all")?;
        assert!(ui.get_results().row_count() > 0);
        runtime.press_key(window, Key::Escape)?;
        assert!(ui.get_tool_query().is_empty());
    }
    render("overview")?;
    runtime.shortcut(window, &[Key::Control], 'k')?;
    assert_eq!(ui.get_page(), "all");
    render("all")?;
    for (query, kind) in [
        ("BAT0 charge limit", "battery_charge_limit"),
        ("screen brightness", "display_brightness"),
        ("internal 240 Hz", "display_refresh_rate"),
        ("keyboard light", "keyboard_backlight"),
    ] {
        let found = ui.invoke_match_tools(ui.get_tools(), query.into());
        assert_eq!(found.row_data(0).unwrap().kind, kind, "{query}");
    }
    for query in [
        "gpu",
        "graphics",
        "graphics mode",
        "dGPU",
        "iGPU",
        "Eco",
        "Ultimate",
    ] {
        let hits = ui.invoke_match_tools(ui.get_tools(), query.into());
        assert_eq!(
            hits.iter().filter(|t| t.page == "gpu").count(),
            1,
            "{query}"
        );
        let first = hits.row_data(0).unwrap();
        assert_eq!(first.shortcut.key, "gpu_switch/", "{query}");
        assert_eq!(
            first.detail,
            ui.global::<Words>().invoke_graphics("hybrid".into())
        );
    }
    // The first result is the actual control. Starring it changes only the layout.
    view::shortcuts::bind(&ui, view::shortcuts::install);
    runtime.type_text(window, "gpu")?;
    for hidden in [true, false] {
        runtime.shortcut(window, &[Key::Control], 'd')?;
        render("all")?;
        assert_eq!(
            ui.get_results().row_data(0).unwrap().shortcut.hidden,
            hidden
        );
        assert_eq!(ui.get_page(), "all");
    }
    let choice = ui.get_tool_choice();
    assert_eq!(choice.page, "gpu");
    slint::select_bundled_translation("zh")?;
    render("all")?;
    let result = ui.get_results().row_data(0).unwrap();
    assert_eq!(
        result.title,
        ui.global::<Words>().invoke_title("gpu_switch".into())
    );
    let graphics = ui.invoke_match_tools(ui.get_tools(), "graphics mode".into());
    assert_eq!(graphics.row_data(0).unwrap().page, "gpu");
    assert_eq!(
        ui.invoke_find_tool(ui.get_results(), ui.get_tool_query(), choice),
        0
    );
    slint::select_bundled_translation("en")?;
    let mut fixed = state.clone();
    fixed.capabilities.retain(|c| c.kind != "gpu_switch");
    view::render(&ui, &fixed, "all", &history, 1);
    let plain = ui.get_results().row_data(0).unwrap();
    assert_eq!(plain.title, "Graphics");
    assert!(plain.shortcut.key.is_empty() && plain.detail.is_empty());
    render("all")?;
    runtime.press_key(window, Key::Escape)?;
    runtime.type_text(window, "display")?;
    let frame = runtime.render(window)?;
    let field = runtime.find_by_id(window, "tool-search")?.bounds();
    assert!(field.width > 150. && field.height > 20.);
    let left = field.x.round() as usize;
    let center = (field.y + field.height * 0.5).round() as usize;
    let red = |x, y| frame.rgba8()[(y * frame.width() as usize + x) * 4];
    let fill = red(left + 100, center);
    // A focused input with a zero-height text rectangle still filters the
    // list. Check for the glyphs themselves, away from the caret and icon.
    assert!(
        (left + 3..left + 35)
            .filter(|&x| { (center - 7..center + 7).any(|y| red(x, y).abs_diff(fill) > 32) })
            .count()
            > 8,
        "The typed search must be visible"
    );
    assert_eq!(ui.get_results().row_data(0).unwrap().title, "Display");
    assert!(ui.get_results().row_count() >= 3);
    let display = ui.get_results();
    assert!(
        display
            .iter()
            .any(|tool| tool.kind == "display_brightness" && tool.detail == "75%")
    );
    assert!(
        display
            .iter()
            .any(|tool| tool.kind == "display_refresh_rate" && tool.detail == "240 Hz")
    );
    runtime.press_key(window, Key::DownArrow)?;
    let target = ui.get_results().row_data(1).unwrap();
    assert!(!target.kind.is_empty());
    let previous = ui.get_tools();
    render("all")?;
    assert_eq!(previous, ui.get_tools());
    runtime.press_key(window, Key::Return)?;
    assert_eq!(ui.get_page(), "display");
    assert_eq!(ui.get_target().kind, target.kind);
    assert_eq!(ui.get_target().device, target.device);
    render("display")?;
    assert!(ui.get_selected_rows().row_count() > 0 && !ui.get_missing_target());
    ui.set_target(Target::default());
    runtime.shortcut(window, &[Key::Control], 'f')?;
    assert_eq!(ui.get_page(), "all");
    render("all")?;
    assert_eq!(ui.get_tool_query(), "display");
    runtime.press_key(window, Key::Escape)?;
    assert!(ui.get_tool_query().is_empty());
    runtime.type_text(window, "brightness")?;
    runtime.shortcut(window, &[Key::Control], 'k')?;
    runtime.type_text(window, "no such tool")?;
    assert_eq!(ui.get_tool_query(), "no such tool");
    assert_eq!(ui.get_results().row_count(), 0);
    runtime.press_key(window, Key::Return)?;
    assert_eq!(ui.get_page(), "all");
    runtime.render(window)?;
    runtime.click(&runtime.find_by_id(window, "clear-search")?)?;
    runtime.type_text(window, "eCo")?;
    runtime.render(window)?;
    runtime.click(&runtime.find_by_id(window, "tool-result-0")?)?;
    assert_eq!(ui.get_page(), "gpu");
    assert!(ui.get_target().kind.is_empty());
    render("overview")?;
    assert!(ui.get_tool_query().is_empty());
    slint::select_bundled_translation("zh")?;
    let words = ui.global::<Words>();
    let query = words.invoke_title("display_brightness".into());
    runtime.type_text(window, &query)?;
    assert_eq!(ui.get_tool_query(), query);
    assert_eq!(ui.get_page(), "all");
    render("all")?;
    assert_eq!(
        ui.get_results().row_data(0).unwrap().kind,
        "display_brightness"
    );
    runtime.press_key(window, Key::Escape)?;
    for (term, kind) in [
        (
            words.invoke_quick_title("display_brightness".into()),
            "display_brightness",
        ),
        (
            words.invoke_title("keyboard_light".into()),
            "keyboard_backlight",
        ),
    ] {
        let hits = ui.invoke_match_tools(ui.get_tools(), term);
        assert_eq!(hits.row_data(0).unwrap().kind, kind);
    }
    let brightness = ui
        .global::<Words>()
        .invoke_title("display_brightness".into());
    runtime.type_text(window, &brightness)?;
    assert_eq!(
        ui.get_results().row_data(0).unwrap().kind,
        "display_brightness"
    );
    ui.set_tool_query(ui.global::<Words>().invoke_title("http_proxy".into()));
    assert_eq!(ui.get_results().row_data(0).unwrap().page, "updates");
    slint::select_bundled_translation("en")?;
    fixture::rog_tray(&mut state, true);
    state.ac_connected = Some(false);
    for cap in &mut state.capabilities {
        if cap.kind == "thermal_profile" {
            cap.choices.retain(|choice| choice != "turbo");
        }
    }
    view::render(&ui, &state, "all", &history, 1);
    ui.set_tool_query("turbo".into());
    assert_eq!(
        ui.get_results().row_data(0).unwrap().kind,
        "thermal_profile"
    );
    assert_eq!(
        ui.get_results().row_data(0).unwrap().detail,
        ui.global::<Words>().invoke_title("turbo_ac".into())
    );
    for cap in &mut state.capabilities {
        if cap.kind == "thermal_profile" {
            cap.status = core::Status::Unsupported;
        }
    }
    view::render(&ui, &state, "all", &history, 1);
    assert_eq!(ui.get_results().row_count(), 0);

    state.capabilities.retain(|cap| cap.kind != "fan_curve");
    for device in ["cpu-fan", "gpu-fan"] {
        state.capabilities.push(core::Capability {
            kind: "fan_curve".into(),
            device: device.into(),
            status: core::Status::ReadOnly,
            ..Default::default()
        });
    }
    view::render(&ui, &state, "all", &history, 1);
    let hits = ui.invoke_match_tools(ui.get_tools(), "gpu".into());
    assert_eq!(hits.row_data(0).unwrap().page, "gpu");
    assert!(hits.iter().any(|tool| tool.device == "gpu-fan"));
    runtime.shortcut(window, &[Key::Control], 'k')?;
    runtime.type_text(window, "fan curve")?;
    let hits = ui.get_results();
    assert_eq!(hits.row_count(), 2);
    assert!(hits.row_data(0).unwrap().title.starts_with("CPU fan"));
    assert!(hits.row_data(1).unwrap().title.starts_with("GPU fan"));
    runtime.render(window)?;
    // Even the first, implicitly selected result has a stable identity.
    assert_eq!(ui.get_tool_choice().device, "cpu-fan");
    let original = state.clone();
    runtime.press(&runtime.find_by_id(window, "tool-result-0")?)?;
    state.capabilities.reverse();
    view::render(&ui, &state, "all", &history, 1);
    runtime.render(window)?;
    runtime.release(&runtime.find_by_id(window, "tool-result-0")?)?;
    assert_eq!(ui.get_page(), "all");
    assert_eq!(
        ui.invoke_find_tool(ui.get_results(), ui.get_tool_query(), ui.get_tool_choice()),
        1
    );
    state.capabilities.retain(|cap| cap.device != "cpu-fan");
    view::render(&ui, &state, "all", &history, 1);
    runtime.render(window)?;
    runtime.find_by_id(window, "search-selection-lost")?;
    ui.global::<QuickControls>()
        .on_arrange(|_, _| panic!("No replacement star"));
    runtime.shortcut(window, &[Key::Control], 'd')?;
    runtime.press_key(window, Key::Return)?;
    assert_eq!(ui.get_page(), "all");
    state = original;
    view::render(&ui, &state, "all", &history, 1);
    runtime.render(window)?;
    runtime.press_key(window, Key::DownArrow)?;
    assert_eq!(ui.get_tool_choice().device, "gpu-fan");
    state.capabilities.reverse();
    view::render(&ui, &state, "all", &history, 1);
    assert_eq!(ui.get_results().row_data(0).unwrap().device, "gpu-fan");
    runtime.render(window)?;
    let both = state.clone();
    state.capabilities.retain(|c| c.device != "gpu-fan");
    view::render(&ui, &state, "all", &history, 1);
    runtime.render(window)?;
    runtime.press_key(window, Key::Return)?;
    assert_eq!(ui.get_page(), "all");
    state = both;
    view::render(&ui, &state, "all", &history, 1);
    runtime.render(window)?;
    runtime.press_key(window, Key::Return)?;
    assert_eq!(ui.get_target().device, "gpu-fan");
    view::render(&ui, &state, "cooling", &history, 1);
    assert_eq!(
        ui.get_selected_rows().row_data(0).unwrap().detail,
        "GPU fan"
    );
    Ok(())
}

pub(super) fn offline_search_and_recovery(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    use std::{cell::Cell, rc::Rc};

    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 360), 1.)?;
    receipt::record(&ui, brightness_report());
    ui.set_can_start_service(true);
    directory::render(&ui, None);
    let retries = Rc::new(Cell::new(0));
    let count = retries.clone();
    ui.on_rescan(move || count.set(count.get() + 1));
    let weak = ui.as_weak();
    ui.on_navigate(move |page| {
        let ui = weak.unwrap();
        ui.set_page(page);
        ui.set_tool_query(Default::default());
        directory::render(&ui, None);
    });
    let weak = ui.as_weak();
    ui.on_locate(move |kind, device| weak.unwrap().set_target(Target { kind, device }));
    let weak = ui.as_weak();
    ui.on_back(move || weak.unwrap().set_page("all".into()));
    ui.on_submit(|_| panic!("Search must not submit a change"));
    ui.on_adjust(|_| panic!("Search must not adjust a device"));
    runtime.render(window)?;
    runtime.click(&runtime.find_by_id(window, "footer-all")?)?;
    runtime.render(window)?;
    assert_eq!(ui.get_page(), "all");
    for id in ["last-change", "retry-connection", "start-service"] {
        let bounds = runtime.find_by_id(window, id)?.bounds();
        assert!(
            bounds.y > 0. && bounds.y + bounds.height <= ui.get_panel_height(),
            "{id}"
        );
    }
    for page in ["settings", "updates", "about"] {
        runtime.find_by_id(window, &format!("tool-page-{page}"))?;
    }
    runtime.type_text(window, "proxy")?;
    runtime.press_key(window, Key::Return)?;
    assert_eq!(ui.get_page(), "updates");
    runtime.render(window)?;
    runtime.shortcut(window, &[Key::Alt], Key::LeftArrow)?;
    assert_eq!(ui.get_page(), "all");
    runtime.render(window)?;
    runtime.click(&runtime.find_by_id(window, "tool-page-settings")?)?;
    assert_eq!(ui.get_page(), "settings");
    runtime.render(window)?;
    runtime.shortcut(window, &[Key::Control], 'k')?;
    runtime.render(window)?;
    runtime.type_text(window, "history")?;
    runtime.press_key(window, Key::Return)?;
    assert_eq!(ui.get_result_view(), ResultView::History);
    ui.set_result_view(ResultView::Closed);
    runtime.render(window)?;
    runtime.shortcut(window, &[Key::Control], 'f')?;
    runtime.type_text(window, "brightness")?;
    runtime.render(window)?;
    runtime.find_by_id(window, "search-empty")?;
    runtime.find_by_id(window, "retry-connection")?;
    runtime.find_by_id(window, "start-service")?;
    assert_eq!(ui.get_results().row_count(), 0);
    runtime.press_key(window, Key::F5)?;
    assert_eq!(retries.get(), 1);
    ui.set_activity(Activity::Refresh);
    runtime.render(window)?;
    runtime.press_key(window, Key::F5)?;
    assert_eq!(retries.get(), 1);
    let (mut state, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut state, &mut history, false);
    view::render(&ui, &state, "all", &history, 1);
    ui.set_activity(Activity::Idle);
    runtime.render(window)?;
    assert_eq!(ui.get_tool_query(), "brightness");
    runtime.press_key(window, Key::Return)?;
    assert_eq!(ui.get_target().kind, "display_brightness");
    runtime.shortcut(window, &[Key::Alt], Key::Home)?;
    assert_eq!(ui.get_page(), "overview");
    Ok(())
}

pub(super) fn language_controls_switch_in_place(runtime: &SnapshotRuntime) -> TestResult {
    let ui = view::new_flyout()?;
    ui.set_page("settings".into());
    ui.set_language("system".into());
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.0)?;
    let weak = ui.as_weak();
    ui.on_configure(move |key, value| {
        assert_eq!(key, "theme");
        weak.unwrap().set_theme(value);
    });
    for theme in ["light", "dark", "system"] {
        runtime.render(window)?;
        runtime.click(&runtime.find_by_id(window, &format!("theme-{theme}"))?)?;
        assert_eq!(ui.get_theme(), theme);
        assert_eq!(ui.get_page(), "settings");
    }

    let weak = ui.as_weak();
    ui.on_configure(move |key, language| {
        assert_eq!(key, "language");
        // Use a fixed Chinese system locale for this preview.
        let locale = if language == "system" {
            "zh"
        } else {
            &language
        };
        slint::select_bundled_translation(locale).unwrap();
        weak.unwrap().set_language(language);
    });
    for (language, heading) in [("zh", "设置"), ("en", "Settings"), ("system", "设置")] {
        runtime.render(window)?;
        runtime.click(&runtime.find_by_id(window, &format!("language-{language}"))?)?;
        assert_eq!(ui.get_language(), language);
        assert_eq!(
            ui.global::<Words>().invoke_title("settings".into()),
            heading
        );
        let frame = runtime.render(window)?;
        let bounds = runtime.find_by_id(window, "language-zh")?.bounds();
        let cx = (bounds.x + bounds.width / 2.0).round() as usize;
        let cy = (bounds.y + bounds.height / 2.0).round() as usize;
        let red = |x, y| frame.rgba8()[(y * frame.width() as usize + x) * 4];
        let fill = red(cx - 32, cy);
        // The centered label has four full-width glyphs at 13 px. Stay
        // inside each cell and above the selection marker.
        for index in 0..4 {
            let left = cx - 26 + index * 13;
            let visible = (cy - 6..cy + 6)
                .any(|y| (left + 2..left + 11).any(|x| red(x, y).abs_diff(fill) > 32));
            assert!(visible, "Missing glyph {index} in language-zh ({language})");
        }
    }
    Ok(())
}

pub(super) fn share_controls_use_one_local_preview(runtime: &SnapshotRuntime) -> TestResult {
    use slint::platform::Key;
    use std::{cell::RefCell, rc::Rc};
    let (mut state, history) = fixture::sample()?;
    state.memory.modules = hardware::modules(false);
    let ui = view::new_flyout()?;
    ui.set_theme("light".into());
    slint::select_bundled_translation("en")?;
    let actions = Rc::new(RefCell::new(Vec::new()));
    let log = actions.clone();
    ui.on_share_action(move |name| log.borrow_mut().push(name.to_string()));
    let log = actions.clone();
    ui.on_rescan(move || log.borrow_mut().push("rescan".into()));
    let log = actions.clone();
    ui.on_back(move || log.borrow_mut().push("back".into()));
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.0)?;
    view::render(&ui, &state, "share", &history, 1);
    card::Specs::capture(&state).card(&ui);
    runtime.render(window)?;
    let find = |id| runtime.find_by_id(window, id);
    let click = |id| runtime.click(&find(id)?);
    assert!(find("share-empty")?.is_visible());
    assert!(!find("share-text")?.is_enabled());
    assert!(!find("share-image")?.is_enabled());
    assert!(!find("share-save")?.is_enabled());
    click("share-memory")?;
    click("share-theme")?;
    assert!(ui.get_share_options().memory && ui.get_share_dark());
    click("share-options")?;
    runtime.render(window)?;
    click("share-board")?;
    let text = card::Specs::capture(&state).card(&ui).text();
    assert!(!text.contains(&state.motherboard.model));
    assert!(text.contains(&state.motherboard.bios));
    click("share-bios")?;
    assert!(find("share-clear-notes").is_err());
    click("share-vendor-Micron")?;
    runtime.press_key(window, Key::Home)?;
    runtime.render(window)?;
    assert_eq!(ui.get_share_options().vendor, "Micron");
    runtime.press_key(window, Key::Return)?;
    assert!(ui.get_share_options().vendor.is_empty());
    click("share-vendor-Micron")?;
    click("share-die-A")?;
    runtime.render(window)?;
    click("share-clear-notes")?;
    let options = ui.get_share_options();
    assert!(options.die.is_empty() && options.vendor.is_empty());
    assert!(options.hide_board && options.hide_bios && options.memory && options.invert);
    runtime.render(window)?;
    assert!(find("share-clear-notes").is_err());
    click("share-board")?;
    click("share-undo-clear")?;
    let restored = ui.get_share_options();
    assert!(!restored.hide_board && restored.hide_bios);
    assert_eq!(restored.vendor, "Micron");
    assert_eq!(restored.die, "A");
    runtime.render(window)?;
    click("share-board")?;
    click("share-clear-notes")?;
    runtime.render(window)?;
    click("share-die-A")?;
    runtime.render(window)?;
    assert!(find("share-undo-clear").is_err());
    let mut no_bios = state.clone();
    no_bios.motherboard.bios.clear();
    card::Specs::capture(&no_bios).card(&ui);
    runtime.render(window)?;
    assert!(find("share-bios").is_err());
    assert!(find("share-board")?.is_visible());
    no_bios.motherboard.model.clear();
    card::Specs::capture(&no_bios).card(&ui);
    runtime.render(window)?;
    assert!(find("share-board").is_err());
    let card = card::Specs::capture(&state).card(&ui);
    assert!(card.text().contains("A-die (User note)"));
    assert!(!card.text().contains("BIOS"));
    ui.set_share_text(card.text().into());
    let (full, preview) = card.render(312)?;
    assert_eq!((full.width(), full.height()), (1200, 1200));
    assert!(full.data().as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    ui.set_share_picture(card::preview(&preview));
    runtime.render(window)?;
    let shortcut = |key| runtime.shortcut(window, &[Key::Control], key);
    shortcut('c')?;
    shortcut('s')?;
    assert!(actions.take().iter().all(|name| name == "refresh"));
    click("share-done")?;
    runtime.render(window)?;
    // Notes survive a rescan and navigation without locking the preview.
    runtime.press_key(window, Key::F5)?;
    runtime.shortcut(window, &[Key::Alt], Key::LeftArrow)?;
    assert_eq!(actions.take(), ["rescan", "back"]);
    shortcut('c')?;
    shortcut('s')?;
    assert_eq!(actions.take(), ["image", "save"]);
    ui.set_activity(Activity::Refresh);
    runtime.render(window)?;
    for id in ["share-image", "share-save", "share-text"] {
        assert!(!find(id)?.is_enabled());
    }
    shortcut('c')?;
    shortcut('s')?;
    assert!(actions.take().is_empty());
    ui.set_activity(Activity::Idle);
    runtime.render(window)?;
    click("share-format")?;
    runtime.render(window)?;
    assert!(find("share-text-preview")?.is_visible());
    shortcut('c')?;
    assert_eq!(actions.take(), ["text"]);
    click("share-format")?;
    runtime.render(window)?;
    assert!(find("share-text-preview").is_err());
    assert!(actions.take().is_empty());
    for id in ["share-text", "share-image", "share-save"] {
        click(id)?;
    }
    assert_eq!(actions.take(), ["text", "image", "save"]);
    // A short work area should shrink only the preview, keeping the
    // original image and all three export actions available.
    ui.set_available_height(387.);
    runtime.set_size(window, (360, 387), 1.)?;
    runtime.render(window)?;
    assert!(ui.get_share_size() < 312.);
    for id in ["share-text", "share-image", "share-save"] {
        let button = find(id)?;
        assert!(button.is_enabled());
        let bounds = button.bounds();
        assert!(bounds.y + bounds.height <= 387., "{id}");
    }
    // A failed image preview must leave the exact text readable. Neither
    // switching previews nor retrying should touch the clipboard.
    assert!(actions.take().iter().all(|name| name == "refresh"));
    ui.set_share_picture(Default::default());
    ui.set_share_failed(true);
    runtime.render(window)?;
    assert!(find("share-text-preview")?.is_visible());
    assert!(find("share-text")?.is_enabled());
    assert!(!find("share-image")?.is_enabled());
    shortcut('c')?;
    shortcut('s')?;
    assert_eq!(actions.take(), ["text"]);
    click("share-retry")?;
    assert_eq!(actions.take(), ["retry"]);
    ui.set_share_failed(false);
    ui.set_share_picture(card::preview(&preview));
    let selected = ui.get_share_options();
    for language in ["zh", "en"] {
        slint::select_bundled_translation(language)?;
        runtime.render(window)?;
        click("share-essentials")?;
        let limited = card::Specs::capture(&state).card(&ui);
        assert!(ui.get_share_options().essentials);
        assert!(!limited.text().contains("A-die"));
        ui.set_share_text(limited.text().into());
        runtime.render(window)?;
        click("share-options")?;
        runtime.render(window)?;
        for id in [
            "share-board",
            "share-bios",
            "share-die-A",
            "share-clear-notes",
        ] {
            assert!(find(id).is_err());
        }
        click("share-restore-details")?;
        assert_eq!(ui.get_share_options(), selected);
        let restored = card::Specs::capture(&state).card(&ui).text();
        assert!(restored.contains("A-die") && !restored.contains("BIOS"));
        ui.set_share_text(restored.into());
        runtime.render(window)?;
        let done = find("share-done")?.bounds();
        assert!(done.y + done.height <= 387.);
        click("share-done")?;
    }
    ui.set_available_height(498.);
    runtime.set_size(window, (360, 498), 1.)?;
    runtime.render(window)?;
    assert_eq!(ui.get_share_size(), 312.);
    assert!(actions.take().iter().all(|name| name == "refresh"));
    ui.set_share_saved("Owls-Memory-1000000000000.png".into());
    ui.set_exporting(true);
    for status in ["saving", "copying"] {
        ui.set_share_status(status.into());
        runtime.render(window)?;
        for id in [
            "share-path",
            "share-folder",
            "share-image",
            "share-text",
            "share-save",
            "share-system",
            "share-memory",
            "share-essentials",
            "share-theme",
            "share-options",
        ] {
            assert!(!find(id)?.is_enabled(), "{id}");
        }
        // Reading either representation is safe during the transfer.
        shortcut('c')?;
        shortcut('s')?;
        click("share-format")?;
        assert_eq!(ui.get_share_options(), selected);
    }
    assert!(actions.take().is_empty());
    ui.set_exporting(false);
    // The last saved PNG remains accessible if copying its path or
    // saving a second copy fails, even after feedback clears.
    for language in ["en", "zh"] {
        slint::select_bundled_translation(language)?;
        for status in ["copy-error", "save-full", ""] {
            ui.set_share_status(status.into());
            runtime.render(window)?;
            for id in ["share-folder", "share-path"] {
                let button = find(id)?;
                let bounds = button.bounds();
                assert!(bounds.x + bounds.width <= 360.0 && bounds.y + bounds.height <= 498.0);
                runtime.click(&button)?;
            }
            assert_eq!(actions.take(), ["folder", "path"]);
        }
    }
    slint::select_bundled_translation("en")?;
    Ok(())
}

pub(super) fn update_controls_respect_proxy_edits_and_consent(
    runtime: &SnapshotRuntime,
) -> TestResult {
    use std::{cell::RefCell, rc::Rc};

    let ui = view::new_flyout()?;
    ui.set_page("updates".into());
    ui.set_update_state("available".into());
    ui.set_update_version("0.2.0".into());
    ui.set_update_sha("0123456789abcdef".repeat(4).into());
    ui.on_valid_proxy(|text| text.is_empty() || text.trim() == EXAMPLE_PROXY);
    let weak = ui.as_weak();
    ui.on_configure(move |key, value| {
        let panel = weak.unwrap();
        if panel.get_settings_failed() {
            panel.set_update_write_error(key);
            return;
        }
        match key.as_str() {
            "http_proxy" => panel.set_http_proxy(value.trim().into()),
            "check_updates" => panel.set_check_updates(value == "true"),
            _ => panic!("Unexpected preference {key}"),
        }
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let log = actions.clone();
    ui.on_update_action(move |name| log.borrow_mut().push(name.to_string()));
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.0)?;
    runtime.render(window)?;
    let find = |id| runtime.find_by_id(window, id);
    let click = |id| runtime.click(&find(id)?);

    // The empty field after a failed load does not authorize direct access.
    // Users can still test a draft or open the release page themselves.
    ui.set_settings_failed(true);
    runtime.render(window)?;
    for id in ["update-check", "update-daily", "update-install"] {
        assert!(!find(id)?.is_enabled(), "{id}");
    }
    ui.set_update_state("idle".into());
    let weak = ui.as_weak();
    ui.on_navigate(move |page| weak.unwrap().set_page(page));
    runtime.render(window)?;
    click("update-release")?;
    click("update-proxy")?;
    runtime.type_text(window, EXAMPLE_PROXY)?;
    runtime.render(window)?;
    click("proxy-test")?;
    assert_eq!(actions.take(), ["release", "test-proxy"]);
    click("update-save")?;
    ui.set_update_error("network".into());
    runtime.render(window)?;
    assert!(find("update-write-error")?.is_visible());
    assert_eq!(ui.get_proxy_draft(), EXAMPLE_PROXY);
    assert!(ui.get_http_proxy().is_empty());
    click("update-settings")?;
    assert_eq!(ui.get_page(), "settings");
    runtime.render(window)?;
    ui.set_settings_failed(false);
    ui.set_update_write_error("".into());
    ui.set_page("updates".into());
    ui.set_update_state("available".into());
    runtime.render(window)?;
    assert!(find("update-settings").is_err());
    assert!(find("update-write-error").is_err());
    assert_eq!(ui.get_proxy_draft(), EXAMPLE_PROXY);
    click("update-revert")?;
    assert_eq!(ui.get_update_error(), "network");
    ui.set_update_error("".into());
    runtime.render(window)?;

    assert!(find("update-proxy")?.bounds().width >= 300.);
    click("update-proxy")?;
    runtime.type_text(window, "http://")?;
    runtime.render(window)?;
    assert!(!find("update-save")?.is_enabled());
    assert!(find("proxy-test").is_err());
    assert!(find("proxy-invalid").is_err());
    runtime.press_key(window, slint::platform::Key::Return)?;
    runtime.render(window)?;
    assert!(find("proxy-invalid").is_ok());
    assert!(ui.get_http_proxy().is_empty());
    click("update-revert")?;
    runtime.render(window)?;
    assert!(find("proxy-invalid").is_err());
    click("update-proxy")?;
    runtime.type_text(window, &format!(" {EXAMPLE_PROXY} "))?;
    for id in ["update-check", "update-daily", "update-install"] {
        assert!(!find(id)?.is_enabled(), "{id}");
    }
    runtime.render(window)?;
    assert!(actions.borrow().is_empty());
    click("proxy-test")?;
    assert_eq!(actions.take(), ["test-proxy"]);
    ui.set_proxy_test("checking".into());
    runtime.render(window)?;
    for id in ["update-proxy", "update-revert", "update-save"] {
        assert!(!find(id)?.is_enabled(), "{id}");
    }
    click("proxy-cancel")?;
    assert_eq!(actions.take(), ["cancel"]);
    ui.set_proxy_test("network".into());
    runtime.render(window)?;
    assert!(find("proxy-result").is_ok());
    assert!(ui.get_http_proxy().is_empty());
    click("update-proxy")?;
    runtime.press_key(window, slint::platform::Key::End)?;
    runtime.type_text(window, " ")?;
    runtime.render(window)?;
    assert!(find("proxy-result").is_err());
    click("update-save")?;
    assert_eq!(ui.get_http_proxy(), EXAMPLE_PROXY);
    click("update-daily")?;
    assert!(ui.get_check_updates());
    click("update-clear")?;
    assert_eq!(ui.get_http_proxy(), EXAMPLE_PROXY);
    assert!(ui.get_unsaved_proxy());
    runtime.render(window)?;
    click("proxy-test")?;
    assert_eq!(actions.take(), ["test-proxy"]);
    ui.set_proxy_test("ok".into());
    runtime.render(window)?;
    assert!(find("proxy-result").is_ok());
    assert_eq!(ui.get_http_proxy(), EXAMPLE_PROXY);
    click("update-revert")?;
    assert!(!ui.get_unsaved_proxy());
    assert!(ui.get_proxy_test().is_empty());
    runtime.render(window)?;
    click("update-clear")?;
    click("update-save")?;
    assert!(ui.get_http_proxy().is_empty());
    let before = find("update-install")?.bounds().y;
    click("update-sha")?;
    runtime.render(window)?;
    assert!(find("update-install")?.bounds().y > before);
    click("update-sha")?;
    ui.set_update_notes("Line one\nLine two\nLine three\nLine four\nLine five".into());
    runtime.render(window)?;
    let collapsed = find("update-install")?.bounds().y;
    click("update-notes")?;
    runtime.render(window)?;
    assert!(find("update-install")?.bounds().y > collapsed);
    click("update-notes")?;
    ui.set_update_notes("".into());
    runtime.render(window)?;
    assert!(actions.borrow().is_empty());
    // Recovery links may open only supported pages. No update or
    // hardware action should be dispatched on the user's behalf.
    ui.set_online(true);
    ui.set_pages(model(["battery".into()]));
    ui.set_update_error("policy".into());
    let pages = Rc::new(RefCell::new(Vec::new()));
    let opened = pages.clone();
    ui.on_navigate(move |page| opened.borrow_mut().push(page.to_string()));
    runtime.render(window)?;
    assert!(find("update-open-gpu").is_err());
    click("update-open-battery")?;
    ui.set_pages(model(["battery".into(), "gpu".into()]));
    ui.set_update_error("graphics".into());
    runtime.render(window)?;
    assert!(find("update-open-battery").is_err());
    click("update-open-gpu")?;
    assert_eq!(pages.take(), ["battery", "gpu"]);
    assert!(actions.borrow().is_empty());
    ui.set_update_error("".into());
    runtime.render(window)?;
    click("update-install")?;
    for phase in ["checking", "downloading", "preparing"] {
        ui.set_update_state(phase.into());
        runtime.render(window)?;
        click("update-cancel")?;
    }
    ui.set_update_state("installing".into());
    runtime.render(window)?;
    assert!(find("update-cancel").is_err());
    ui.set_update_state("available".into());
    ui.set_update_error("network".into());
    runtime.render(window)?;
    click("update-install")?;
    ui.set_update_error("".into());
    ui.set_update_state("managed".into());
    runtime.render(window)?;
    assert!(find("update-install").is_err());
    click("update-release")?;
    ui.set_update_state("error".into());
    runtime.render(window)?;
    click("update-check")?;
    ui.set_update_state("manual".into());
    runtime.render(window)?;
    for id in [
        "update-check",
        "update-daily",
        "update-install",
        "update-proxy",
    ] {
        assert!(find(id).is_err(), "{id}");
    }
    click("update-release")?;
    assert_eq!(
        *actions.borrow(),
        [
            "install", "cancel", "cancel", "cancel", "install", "release", "check", "release"
        ]
    );
    Ok(())
}
