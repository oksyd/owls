//! Render the tray panel without a display, user configuration or hardware.
//! cargo run --locked --no-default-features --features snapshot --example snapshot -- --help
use std::{ffi::OsString, path::PathBuf};

use osarg::{Arg, Parser};
use slint::{ComponentHandle, Model};
use slint_snapshot::{SnapshotRuntime, runtime::ClockMode};

// Owls is a binary-only crate. Share only its model and presentation modules,
// leaving service, IPC, tray initialization and native providers out of this process.
#[path = "../src/ui/card/mod.rs"]
mod card;
#[path = "../src/core/mod.rs"]
#[allow(dead_code)]
mod core;
#[path = "../src/ui/directory.rs"]
mod directory;
#[path = "../src/ui/fixture.rs"]
mod fixture;
#[path = "../src/ui/fonts.rs"]
mod fonts;
#[path = "../src/providers/mock/hardware.rs"]
mod hardware;
#[path = "../src/ui/history.rs"]
#[allow(dead_code)]
mod history;
#[path = "../src/i18n/messages.rs"]
mod i18n;
#[path = "../src/ui/view.rs"]
#[allow(dead_code)]
mod view;
use view::model;
slint::include_modules!();

const EXAMPLE_PROXY: &str = "http://proxy.example.com:8080";

const HELP: &str = "Render Owls panel previews to PNG using fixed simulated telemetry

Usage: snapshot [OPTIONS]

      --thinkpad           Simulate ThinkPad firmware and charging controls
      --strix              Simulate a ROG STRIX desktop with Smart Fan IV and Aura
      --page <PAGE>        Render a single page, e.g. tray, share, settings or review
      --language <en|zh>   Set the preview language (default en)
      --theme <light|dark> Override the preset theme
      --expanded           Show the expanded 520px panel
      --scale <FACTOR>     Set the display scale (default 1)
      --output-dir <DIR>   Save PNGs here (default <target>/snapshots)
  -h, --help               Print help";

#[derive(Default)]
struct Options {
    thinkpad: bool,
    strix: bool,
    page: Option<String>,
    language: Option<String>,
    theme: Option<String>,
    expanded: bool,
    scale: Option<f32>,
    output_dir: Option<PathBuf>,
}

impl Options {
    fn parse(
        mut args: Parser<impl Iterator<Item = OsString>>,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let mut options = Self::default();
        while let Some(arg) = args.next()? {
            match arg {
                Arg::Short('h') | Arg::Long("help") => {
                    args.check_flag()?;
                    return Ok(None);
                }
                Arg::Long("thinkpad") => args.store_flag(&mut options.thinkpad)?,
                Arg::Long("strix") => args.store_flag(&mut options.strix)?,
                Arg::Long("expanded") => args.store_flag(&mut options.expanded)?,
                Arg::Long("language") => args.store_string(&mut options.language)?,
                Arg::Long("theme") => args.store_string(&mut options.theme)?,
                Arg::Long("scale") => args.store_parse(&mut options.scale)?,
                Arg::Long("page") => args
                    .value_opt()?
                    .ok_or("--page requires a page")?
                    .store_string(&mut options.page)?,
                Arg::Long("output-dir") => args
                    .value_opt()?
                    .filter(|v| !v.as_os_str().is_empty())
                    .ok_or("--output-dir requires a directory")?
                    .store_path_buf(&mut options.output_dir)?,
                other => return Err(other.unexpected().into()),
            }
        }
        if options.thinkpad && options.strix {
            return Err("Choose either --thinkpad or --strix".into());
        }
        if !matches!(options.language.as_deref(), None | Some("en" | "zh")) {
            return Err("--language must be en or zh".into());
        }
        if !matches!(options.theme.as_deref(), None | Some("light" | "dark")) {
            return Err("--theme must be light or dark".into());
        }
        if options.scale.is_some_and(|v| !v.is_finite() || v <= 0.0) {
            return Err("--scale must be a finite positive number".into());
        }
        Ok(Some(options))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = match Options::parse(Parser::from_env()) {
        Ok(Some(options)) => options,
        Ok(None) => {
            println!("{HELP}");
            return Ok(());
        }
        Err(error) => {
            eprintln!("error: {error}\n\nRun snapshot --help for usage.");
            std::process::exit(2);
        }
    };
    let scale = options.scale.unwrap_or(1.0);
    let output = options.output_dir.unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into()))
            .join("snapshots")
    });
    let runtime = SnapshotRuntime::builder()
        .clock_mode(ClockMode::Manual)
        .build()?;
    let pages: Vec<&str> = match options.page.as_deref() {
        Some(page) => vec![page],
        None => fixture::PREVIEWS
            .iter()
            .map(|preview| preview.0)
            .chain([
                "tray",
                "all",
                "tray-gpu",
                "review",
                "updates",
                "share",
                "share-memory",
            ])
            .collect(),
    };
    let language = options.language.as_deref().unwrap_or("en");
    for name in pages {
        let (_, theme) = fixture::PREVIEWS
            .into_iter()
            .find(|preview| preview.0 == name)
            .unwrap_or((
                name,
                if name == "share-memory" {
                    "light"
                } else {
                    "dark"
                },
            ));
        let theme = options.theme.as_deref().unwrap_or(theme);
        let page = match name {
            "tray" | "tray-local" | "tray-authorize" | "tray-offline" | "tray-hot" | "review" => {
                "overview"
            }
            "tray-gpu" | "tray-gpu-enable" => "gpu",
            "tray-display" => "display",
            "tray-power" => "performance",
            "tray-update" => "overview",
            "share-memory" | "share-options" => "share",
            "updates" | "updates-managed" | "updates-manual" | "updates-error"
            | "updates-progress" => "settings",
            page => page,
        };
        let (mut snapshot, mut history) = fixture::sample()?;
        if options.strix {
            fixture::strix(&mut snapshot);
        } else if options.thinkpad {
            fixture::thinkpad(&mut snapshot);
            fixture::laptop_controls(&mut snapshot);
        } else if page != "monitoring" {
            fixture::quick_panel(&mut snapshot, &mut history, name == "tray-hot");
        }
        if name == "tray-local" {
            snapshot.service = "local".into();
            snapshot.simulated = false;
        }
        if page == "share" && !options.thinkpad && !options.strix {
            snapshot.simulated = true;
            snapshot.device.os = "Windows 11 Pro".into();
            snapshot.cpu.model = "AMD Ryzen 7 7800X3D".into();
            snapshot.cpu.cores = Some(8);
            snapshot.cpu.threads = Some(16);
            snapshot.gpu = vec![core::Gpu {
                id: "dgpu".into(),
                model: "GeForce RTX 4070 SUPER".into(),
                vram_bytes: Some(12 << 30),
                ..Default::default()
            }];
            if name == "share-options" {
                fixture::add_graphics(&mut snapshot);
            }
            snapshot.motherboard.model = "ROG STRIX B650E-F GAMING WIFI".into();
            snapshot.motherboard.bios = "2613".into();
            snapshot.memory.modules = hardware::modules(false);
            snapshot.storage = hardware::storage();
        }
        let ui = view::new_flyout()?;
        if name == "tray-power" && !options.thinkpad && !options.strix {
            fixture::flow_power(&mut snapshot);
        }
        if matches!(name, "tray-gpu-enable" | "tray-authorize")
            && !options.thinkpad
            && !options.strix
        {
            fixture::local_rog(&mut snapshot);
            ui.set_can_elevate_controls(true);
        }
        slint::select_bundled_translation(language)?;
        ui.set_tray(true);
        ui.set_close_to_tray(true);
        ui.set_language(language.into());
        ui.set_theme(theme.into());
        ui.set_app_version(env!("CARGO_PKG_VERSION").into());
        if matches!(name, "updates" | "updates-managed" | "tray-update") {
            let notes = "Improved tray placement, GPU mode switching and battery readings.";
            if name == "updates-managed" {
                ui.set_update_state("managed".into());
            } else {
                ui.set_update_state("available".into());
                ui.set_update_sha("0123456789abcdef".repeat(4).into());
            }
            ui.set_update_version("0.2.0".into());
            ui.set_update_notes(notes.into());
            ui.set_check_updates(true);
            ui.set_http_proxy(EXAMPLE_PROXY.into());
        } else if name == "updates-manual" {
            ui.set_update_state("manual".into());
        } else if name == "updates-error" {
            ui.set_update_state("error".into());
            ui.set_update_error("network".into());
        } else if name == "updates-progress" {
            ui.set_update_state("downloading".into());
            ui.set_update_progress(64);
        }
        ui.set_expanded(options.expanded);
        let width = ui.get_panel_width().round() as u32;
        runtime.set_size(ui.window(), (width, 440), scale)?;
        if name != "tray-offline" {
            view::render(&ui, &snapshot, page, &history, 1);
        }
        if page == "share" {
            ui.set_share_options(ShareOptions {
                memory: name == "share-memory",
                die: if snapshot.memory.modules.is_empty() {
                    ""
                } else {
                    "A"
                }
                .into(),
                ..Default::default()
            });
            let card = card::Card::from_ui(&ui, &snapshot);
            let (pixels, preview) = card.render((ui.get_share_size() * scale).round() as u32)?;
            ui.set_share_picture(card::preview(&preview));
            std::fs::create_dir_all(&output)?;
            std::fs::write(
                output.join(format!("{name}-card.png")),
                pixels.encode_png()?,
            )?;
            println!("{}", card.text());
        }
        if name == "review" {
            let title = |key: &str| ui.global::<Words>().invoke_title(key.into());
            let change = format!(
                "{}\n{}    →    {}",
                title("performance_profile"),
                title("balanced"),
                title("quiet")
            );
            ui.set_preview(change.into());
            ui.set_confirmable(true);
        }
        if ui.get_page() != page
            || name == "tray-gpu" && ui.get_data().graphics.status.is_empty()
            || name == "tray-display"
                && !ui
                    .get_data()
                    .shortcuts
                    .iter()
                    .any(|r| r.name == "display_refresh_rate")
        {
            return Err(format!("Unknown or unavailable page '{name}'").into());
        }
        // Lay out conditional sections before measuring their content height.
        let _ = runtime.render(ui.window())?;
        let height = ui.get_panel_height().round() as u32;
        runtime.set_size(ui.window(), (width, height), scale)?;
        if name == "share-options" {
            runtime.render(ui.window())?;
            runtime.click(&runtime.find_by_id(ui.window(), "share-options")?)?;
        }
        let path = output.join(format!("{name}.png"));
        let frame = runtime.render(ui.window())?;
        frame.write_png(&path)?;
        println!(
            "{}  {}×{}  {language}  {theme}",
            path.display(),
            frame.width(),
            frame.height()
        );
    }
    Ok(())
}

#[test]
fn snapshot_arguments() {
    let parse = |args: &str| Options::parse(Parser::from_args(args.split_whitespace()));
    assert!(parse("--help").unwrap().is_none());
    let opts = parse(
        "--thinkpad --page=tray --expanded --language zh --theme dark --scale 2 \
         --output-dir=images",
    )
    .unwrap()
    .unwrap();
    assert!(opts.thinkpad && opts.expanded);
    assert_eq!(opts.page.as_deref(), Some("tray"));
    assert_eq!(opts.scale, Some(2.0));
    assert_eq!(opts.output_dir, Some(PathBuf::from("images")));
    for args in [
        "--strix --thinkpad",
        "--theme blue",
        "--language fr",
        "--scale NaN",
        "--expanded=false",
        "--output-dir --expanded",
        "--page",
        "--scale 2 --scale 1",
    ] {
        assert!(parse(args).is_err(), "{args}");
    }
}

#[cfg(unix)]
#[test]
fn snapshot_output_preserves_native_paths() {
    use std::os::unix::ffi::OsStringExt;
    let directory = OsString::from_vec(b"preview-\xff".to_vec());
    let args = Parser::from_args([OsString::from("--output-dir"), directory.clone()]);
    let opts = Options::parse(args).unwrap().unwrap();
    assert_eq!(opts.output_dir, Some(PathBuf::from(directory)));
}

#[test]
fn tray_home_and_update_controls() -> Result<(), Box<dyn std::error::Error>> {
    // Slint installs one platform. Each scenario gets its own window.
    let runtime = SnapshotRuntime::new()?;
    selected_presets_stand_out_in_both_themes(&runtime)?;
    home_controls_respect_device_and_state(&runtime)?;
    share_controls_use_one_local_preview(&runtime)?;
    update_controls_respect_proxy_edits_and_consent(&runtime)?;
    language_controls_switch_in_place(&runtime)
}

#[cfg(test)]
fn language_controls_switch_in_place(
    runtime: &SnapshotRuntime,
) -> Result<(), Box<dyn std::error::Error>> {
    let ui = view::new_flyout()?;
    ui.set_page("settings".into());
    ui.set_language("system".into());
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
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.0)?;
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

#[cfg(test)]
fn share_controls_use_one_local_preview(
    runtime: &SnapshotRuntime,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::{cell::RefCell, rc::Rc};
    let (mut state, history) = fixture::sample()?;
    state.memory.modules = hardware::modules(false);
    let ui = view::new_flyout()?;
    ui.set_theme("light".into());
    slint::select_bundled_translation("en")?;
    let actions = Rc::new(RefCell::new(Vec::new()));
    let log = actions.clone();
    ui.on_share_action(move |name| log.borrow_mut().push(name.to_string()));
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.0)?;
    view::render(&ui, &state, "share", &history, 1);
    runtime.render(window)?;
    let find = |id| runtime.find_by_id(window, id);
    let click = |id| runtime.click(&find(id)?);
    assert!(!find("share-image")?.is_enabled());
    assert!(!find("share-save")?.is_enabled());
    click("share-memory")?;
    click("share-theme")?;
    assert!(ui.get_share_options().memory && ui.get_share_dark());
    click("share-options")?;
    runtime.render(window)?;
    click("share-bios")?;
    click("share-die-A")?;
    let card = card::Card::from_ui(&ui, &state);
    assert!(card.text().contains("A-die (User note)"));
    assert!(!card.text().contains("BIOS"));
    click("share-done")?;
    let (full, preview) = card.render(312)?;
    assert_eq!((full.width(), full.height()), (1200, 1200));
    assert!(full.data().as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    ui.set_share_picture(card::preview(&preview));
    runtime.render(window)?;
    assert!(actions.take().iter().all(|name| name == "refresh"));
    for id in ["share-text", "share-image", "share-save"] {
        click(id)?;
    }
    assert_eq!(actions.take(), ["text", "image", "save"]);
    Ok(())
}

#[cfg(test)]
fn selected_presets_stand_out_in_both_themes(
    runtime: &SnapshotRuntime,
) -> Result<(), Box<dyn std::error::Error>> {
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
        for id in [
            "quick-mode-balanced",
            "quick-gpu-hybrid",
            "quick-keyboard_backlight-2",
        ] {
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

#[cfg(test)]
fn home_controls_respect_device_and_state(
    runtime: &SnapshotRuntime,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::core::{Action, Capability, Change, Snapshot, Status};
    use serde_json::json;
    use std::{cell::RefCell, rc::Rc};

    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.0)?;
    let changes = Rc::new(RefCell::new(Vec::new()));
    let log = changes.clone();
    ui.on_submit(move |token| {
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
    let show = |state: &Snapshot| -> Result<(), Box<dyn std::error::Error>> {
        view::render(&ui, state, "overview", &history, 1);
        runtime.render(window)?;
        Ok(())
    };
    show(&rog)?;
    let click = |id| runtime.click(&find(id)?);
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
    let slider = find("quick-brightness")?;
    runtime.press(&slider)?;
    assert!(changes.borrow().is_empty());
    runtime.release(&slider)?;
    expect("display_brightness", "internal", json!(40));
    runtime.key_down(window, slint::platform::Key::Home)?;
    assert!(changes.borrow().is_empty());
    runtime.key_up(window, slint::platform::Key::Home)?;
    expect("display_brightness", "internal", json!(10));
    let pages = Rc::new(RefCell::new(Vec::new()));
    let log = pages.clone();
    ui.on_navigate(move |page| log.borrow_mut().push(page.to_string()));
    click("quick-details-gpu")?;
    click("quick-monitor")?;
    click("share-device")?;
    assert_eq!(pages.take(), ["gpu", "monitoring", "share"]);
    assert!(changes.borrow().is_empty());

    ui.set_busy(true);
    for id in ["quick-mode-quiet", "quick-gpu-eco", "quick-brightness"] {
        assert!(!find(id)?.is_enabled(), "{id}");
    }
    ui.set_busy(false);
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
    show(&rog)?;
    assert!(find("quick-mode-quiet").is_err() && find("quick-gpu-eco").is_err());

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
    Ok(())
}

#[cfg(test)]
fn update_controls_respect_proxy_edits_and_consent(
    runtime: &SnapshotRuntime,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::{cell::RefCell, rc::Rc};

    let ui = view::new_flyout()?;
    ui.set_page("settings".into());
    ui.set_update_state("available".into());
    ui.set_update_version("0.2.0".into());
    ui.set_update_sha("0123456789abcdef".repeat(4).into());
    let weak = ui.as_weak();
    ui.on_configure(move |key, value| {
        let panel = weak.unwrap();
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

    click("update-proxy")?;
    runtime.type_text(window, &format!(" {EXAMPLE_PROXY} "))?;
    for id in ["update-check", "update-daily", "update-install"] {
        assert!(!find(id)?.is_enabled(), "{id}");
    }
    click("update-save")?;
    assert_eq!(ui.get_http_proxy(), EXAMPLE_PROXY);
    click("update-daily")?;
    assert!(ui.get_check_updates());
    click("update-clear")?;
    assert!(ui.get_http_proxy().is_empty());
    let before = find("update-install")?.bounds().y;
    click("update-sha")?;
    runtime.render(window)?;
    assert!(find("update-install")?.bounds().y > before);
    assert!(actions.borrow().is_empty());
    click("update-install")?;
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
        ["install", "release", "check", "release"]
    );
    Ok(())
}
