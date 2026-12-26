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
#[path = "../src/ui/editor.rs"]
#[allow(dead_code)]
mod editor;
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
#[path = "../src/ui/profiles.rs"]
#[allow(dead_code)]
mod profiles;
#[path = "../src/ui/receipt.rs"]
mod receipt;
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
      --page <PAGE>        Render one view, e.g. tray, share, rule-editor, color-editor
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
                "tray-rog",
                "rog-performance",
                "rog-light",
                "tray-authorize",
                "tray-auto",
                "tray-undo",
                "tray-keyboard",
                "graphics-review",
                "about",
                "all",
                "tray-gpu",
                "review",
                "brightness-review",
                "last-change",
                "diagnostics",
                "quit",
                "settings-error",
                "profile-recovery",
                "updates",
                "profiles",
                "profile-editor",
                "shortcuts",
                "automation",
                "rule-editor",
                "charge-editor",
                "color-editor",
                "level-editor",
                "power-editor",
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
            "tray" | "tray-rog" | "tray-local" | "tray-undo" | "tray-authorize"
            | "tray-offline" | "tray-hot" | "review" | "tray-auto" | "tray-keyboard"
            | "graphics-review" => "overview",
            "tray-gpu" | "tray-gpu-enable" | "tray-gpu-local" | "tray-gpu-unknown"
            | "tray-gpu-ac" => "gpu",
            "tray-display" | "level-editor" => "display",
            "tray-power" | "power-editor" => "performance",
            "rog-performance" => "performance",
            "rog-light" => "light",
            "rule-editor" => "automation",
            "profile-editor" | "profile-recovery" => "profiles",
            "settings-error" => "settings",
            "quit" | "brightness-review" | "last-change" => "overview",
            "charge-editor" => "battery",
            "color-editor" => "light",
            "tray-update" => "overview",
            "share-memory" | "share-options" => "share",
            "updates" | "updates-managed" | "updates-manual" | "updates-error"
            | "updates-progress" => "updates",
            page => page,
        };
        let (mut snapshot, mut history) = fixture::sample()?;
        if options.strix || name == "color-editor" {
            fixture::strix(&mut snapshot);
        } else if options.thinkpad || name == "charge-editor" {
            fixture::thinkpad(&mut snapshot);
            fixture::laptop_controls(&mut snapshot);
        } else if page != "monitoring" {
            fixture::quick_panel(&mut snapshot, &mut history, name == "tray-hot");
        }
        if page == "diagnostics" {
            for cap in &mut snapshot.capabilities {
                match cap.kind.as_str() {
                    "gpu_switch" => cap.status = core::Status::Conflict,
                    "display_brightness" => cap.status = core::Status::DriverMissing,
                    _ => {}
                }
            }
        }
        let linux_local = matches!(name, "tray-local" | "tray-gpu-local");
        if linux_local {
            snapshot.service = "local".into();
            snapshot.simulated = false;
        }
        if matches!(name, "tray-gpu-unknown" | "tray-gpu-ac") {
            if !snapshot
                .capabilities
                .iter()
                .any(|cap| cap.kind == "gpu_switch")
            {
                return Err("This fixture has no graphics mode".into());
            }
            snapshot.simulated = false;
            snapshot.service = "ready".into();
            let discrete = name == "tray-gpu-ac";
            snapshot.ac_connected = Some(!discrete);
            for cap in &mut snapshot.capabilities {
                if matches!(cap.kind.as_str(), "gpu_switch" | "gpu_mux") {
                    cap.current = serde_json::json!(discrete.then_some("discrete"));
                    cap.readable = discrete;
                }
            }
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
        ui.set_can_start_service(linux_local);
        if matches!(
            name,
            "tray-auto" | "tray-undo" | "graphics-review" | "tray-keyboard"
        ) {
            office_rule(&mut snapshot, name == "tray-undo");
        }
        if page == "profiles" {
            snapshot.automation.config_revision = 1;
        }
        if page == "automation" {
            let status = &mut snapshot.automation;
            status.config_revision = 1;
            status.enabled = true;
            status.automatic_profiles = snapshot.profiles.clone();
            status.rules.push("Travel".into());
            status.rule_details.push(core::RuleStatus {
                rule: core::policy::Rule {
                    disabled: false,
                    name: "Travel".into(),
                    event: core::policy::Trigger::BatteryBelow,
                    threshold: Some(25.),
                    restore_threshold: Some(40.),
                    profile: "balanced".into(),
                    duration_ms: Some(5000),
                    cooldown_ms: Some(30000),
                },
                error: None,
            });
        }
        if matches!(name, "tray-power" | "power-editor") && !options.thinkpad && !options.strix {
            fixture::flow_power(&mut snapshot);
        }
        if !options.thinkpad && !options.strix {
            match name {
                "rog-light" => fixture::rog_tray(&mut snapshot, true),
                "tray-rog" | "rog-performance" => fixture::rog_compatibility(&mut snapshot),
                _ => {}
            }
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
            ui.set_proxy_draft(EXAMPLE_PROXY.into());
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
            let card = card::Specs::capture(&snapshot).card(&ui);
            let (pixels, preview) = card.render((ui.get_share_size() * scale).round() as u32)?;
            ui.set_share_picture(card::preview(&preview));
            std::fs::create_dir_all(&output)?;
            std::fs::write(
                output.join(format!("{name}-card.png")),
                pixels.encode_png()?,
            )?;
            println!("{}", card.text());
        }
        if matches!(name, "profile-editor" | "profile-recovery") {
            let draft = profiles::Draft::open(&ui, &snapshot, None)?;
            let mut fields = ui.get_edit_fields();
            fields.value = "Work day".into();
            ui.set_edit_fields(fields);
            draft.action("Work day", &snapshot)?;
            if name == "profile-recovery" {
                ui.set_can_start_service(true);
                ui.set_simulated(false);
                ui.set_local(true);
                ui.set_draft_blocked(true);
            }
        }
        if name == "settings-error" {
            ui.set_error("settings_write_error".into());
        }
        if name == "quit" {
            ui.set_simulated(false);
            ui.set_exit_warning(ExitWarning {
                gpu: true,
                charging: true,
                ..Default::default()
            });
        }
        if name == "tray-undo" {
            ui.set_undo_timeout(6000);
            ui.set_undo_change(brightness_change());
        }
        if name == "graphics-review" {
            ui.set_graphics_review(GraphicsReview {
                previous: "hybrid".into(),
                target: "discrete".into(),
                reboot: true,
            });
            ui.set_gpu_warning(true);
            ui.set_preview("gpu_switch".into());
            ui.set_confirmable(true);
        }
        if name == "last-change" {
            ui.set_last_change(partial_report());
            ui.set_showing_result(true);
        }
        if name == "brightness-review" {
            brightness_review(&ui);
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
        if matches!(
            name,
            "rule-editor" | "charge-editor" | "level-editor" | "power-editor"
        ) {
            let button = ui
                .get_rows()
                .iter()
                .find_map(|row| {
                    row.choices.iter().find(|option| match name {
                        "rule-editor" => option.label == "edit_rule",
                        "level-editor" => {
                            row.name == "display_brightness" && option.label == "custom"
                        }
                        "power-editor" => row.name == "ppt_pl1_spl" && option.label == "custom",
                        _ => row.name == "battery_charge_threshold" && option.label == "custom",
                    })
                })
                .ok_or("Editor unavailable on the simulated device")?;
            let draft = editor::Draft::open(&ui, &snapshot, serde_json::from_str(&button.token)?)?;
            if name == "power-editor" {
                // A command has no current level and must start unselected.
                assert_eq!(ui.get_edit_fields().selection, -1);
            } else {
                if name == "level-editor" {
                    let mut fields = ui.get_edit_fields();
                    fields.selection = 41;
                    ui.set_edit_fields(fields);
                }
                draft.action(&ui.get_edit_fields(), &snapshot)?;
            }
        }
        if name == "color-editor" {
            let draft = open_color_editor(&ui, &snapshot)?;
            let mut fields = ui.get_edit_fields();
            fields.value = "#8274ED".into();
            draft.action(&fields, &snapshot)?;
            ui.set_edit_fields(fields);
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
        if name == "tray-keyboard" {
            runtime.render(ui.window())?;
            runtime.click(&runtime.find_by_id(ui.window(), "quick-brightness")?)?;
            runtime.press_key(ui.window(), slint::platform::Key::Home)?;
            for _ in 0..7 {
                runtime.press_key(ui.window(), slint::platform::Key::PageUp)?;
            }
            runtime.press_key(ui.window(), slint::platform::Key::LeftArrow)?;
        }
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

fn open_color_editor(
    ui: &Flyout,
    state: &core::Snapshot,
) -> Result<editor::Draft, Box<dyn std::error::Error>> {
    let custom = ui
        .get_lights()
        .iter()
        .find_map(|light| light.data.choices.iter().find(|c| c.label == "custom"))
        .ok_or("No custom color action")?;
    let action = serde_json::from_str(&custom.token)?;
    Ok(editor::Draft::open(ui, state, action)?)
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

fn partial_report() -> ChangeReport {
    let mut reply = core::Response::new(10, "Readback mismatch");
    reply.snapshot = Some(core::Snapshot {
        timestamp: 13_660_000,
        ..Default::default()
    });
    reply.data = serde_json::json!([
        {"kind":"battery_charge_threshold","device":"BAT0","status":"restored","desired":[40,85],"actual":[40,80]},
        {"kind":"battery_charge_threshold","device":"BAT1","status":"unverified","desired":[55,90],"actual":[55,80],"error":"Readback mismatch"},
        {"kind":"display_refresh_rate","device":"internal","status":"skipped","desired":120}
    ]);
    receipt::report(
        &core::Action::ProfileApply {
            name: "Travel".into(),
        },
        &reply,
    )
}

fn brightness_change() -> LevelChange {
    LevelChange {
        kind: "display_brightness".into(),
        previous: "45%".into(),
        next: "70%".into(),
        ..Default::default()
    }
}

fn office_rule(s: &mut core::Snapshot, manual: bool) {
    let rule = core::policy::Rule {
        name: "Office".into(),
        profile: "balanced".into(),
        event: core::policy::Trigger::AcConnected,
        disabled: false,
        threshold: None,
        restore_threshold: None,
        duration_ms: None,
        cooldown_ms: None,
    };
    s.automation = core::AutomationStatus {
        enabled: true,
        config_revision: 1,
        active_rule: (!manual).then(|| rule.name.clone()),
        override_until: manual.then_some(s.timestamp + 14 * 60_000),
        rules: vec![rule.name.clone()],
        automatic_profiles: vec![rule.profile.clone()],
        rule_details: vec![core::RuleStatus { rule, error: None }],
        ..Default::default()
    };
    for cap in &mut s.capabilities {
        match cap.kind.as_str() {
            "performance_profile" if manual => cap.current = "performance".into(),
            "display_brightness" => cap.current = (if manual { 70 } else { 45 }).into(),
            "display_refresh_rate" => cap.current = 120.into(),
            _ => {}
        }
    }
}

fn brightness_review(ui: &Flyout) {
    let title = ui
        .global::<Words>()
        .invoke_title("display_brightness".into());
    ui.set_levels(LevelReview {
        title: title.clone(),
        previous: "75%".into(),
        labels: view::model((1..=100).map(|n| format!("{n}%").into())),
        checked: 39,
        selection: 39,
    });
    ui.set_preview(title);
    ui.set_confirmable(true);
}

#[test]
fn tray_home_and_update_controls() -> Result<(), Box<dyn std::error::Error>> {
    // Slint installs one platform. Each scenario gets its own window.
    let runtime = SnapshotRuntime::new()?;
    selected_presets_stand_out_in_both_themes(&runtime)?;
    home_controls_respect_device_and_state(&runtime)?;
    share_controls_use_one_local_preview(&runtime)?;
    update_controls_respect_proxy_edits_and_consent(&runtime)?;
    threshold_editor_preserves_its_fields(&runtime)?;
    custom_colors_require_a_preview(&runtime)?;
    precise_levels_require_a_preview(&runtime)?;
    review_and_diagnostics(&runtime)?;
    result_and_rule_controls(&runtime)?;
    profile_selection_survives_polling_and_review(&runtime)?;
    dual_battery_profiles_keep_their_slot_assignments(&runtime)?;
    customize_the_tray_without_touching_hardware(&runtime)?;
    long_choices_wrap_and_active_settings_do_nothing(&runtime)?;
    tray_preferences_and_compact_layout(&runtime)?;
    language_controls_switch_in_place(&runtime)
}

#[cfg(test)]
fn result_and_rule_controls(runtime: &SnapshotRuntime) -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::Key;
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut state, history) = fixture::sample()?;
    view::render(&ui, &state, "diagnostics", &history, 1);
    ui.set_last_change(partial_report());
    let weak = ui.as_weak();
    ui.on_back(move || weak.unwrap().invoke_answer(false));
    let weak = ui.as_weak();
    ui.on_answer(move |yes| {
        assert!(!yes);
        weak.unwrap().set_showing_result(false);
    });
    let find = |key| runtime.find_by_id(window, key);
    runtime.render(window)?;
    runtime.click(&find("last-change")?)?;
    runtime.render(window)?;
    assert!(ui.get_showing_result() && ui.get_modal() && !ui.get_confirmable());
    runtime.press_key(window, Key::Escape)?;
    assert!(!ui.get_showing_result());
    runtime.render(window)?;
    runtime.click(&find("last-change")?)?;
    runtime.render(window)?;
    runtime.click(&find("result-close")?)?;
    assert!(!ui.get_modal());

    state.automation.config_revision = 42;
    state.automation.automatic_profiles = vec!["balanced".into()];
    view::render(&ui, &state, "automation", &history, 1);
    let token = ui
        .get_rows()
        .iter()
        .find_map(|r| r.choices.iter().find(|c| c.label == "create_rule"))
        .unwrap()
        .token;
    let draft = editor::Draft::open(&ui, &state, serde_json::from_str(&token)?)?;
    let mut fields = ui.get_edit_fields();
    fields.value = "Travel".into();
    fields.event = 2;
    fields.threshold = "25".into();
    fields.restore = "40".into();
    ui.set_edit_fields(fields);
    runtime.render(window)?;
    runtime.click(&find("rule-disabled")?)?;
    assert!(
        matches!(draft.action(&ui.get_edit_fields(),&state)?,core::Action::RuleSave{rule,..} if rule.disabled)
    );
    runtime.click(&find("rule-enabled")?)?;
    assert!(!ui.get_edit_fields().disabled);
    assert_eq!(ui.get_edit_fields().threshold, "25");
    Ok(())
}

#[cfg(test)]
fn review_and_diagnostics(runtime: &SnapshotRuntime) -> Result<(), Box<dyn std::error::Error>> {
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
        ui.set_confirmable(levels.checked == index);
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
    runtime.render(window)?;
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
    assert!(issues[0].detail.contains(" · "));
    assert!(!ui.get_technical());
    runtime.click(&find("diagnostics-details")?)?;
    view::render(&ui, &state, "diagnostics", &history, 1);
    runtime.render(window)?;
    assert!(ui.get_technical());
    runtime.click(&find("diagnostics-details")?)?;
    assert!(!ui.get_technical());
    Ok(())
}

#[cfg(test)]
fn custom_colors_require_a_preview(
    runtime: &SnapshotRuntime,
) -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::Key;
    use std::{cell::Cell, rc::Rc};
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut state, history) = fixture::sample()?;
    fixture::strix(&mut state);
    view::render(&ui, &state, "light", &history, 1);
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

#[cfg(test)]
fn long_choices_wrap_and_active_settings_do_nothing(
    runtime: &SnapshotRuntime,
) -> Result<(), Box<dyn std::error::Error>> {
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

#[cfg(test)]
fn precise_levels_require_a_preview(
    runtime: &SnapshotRuntime,
) -> Result<(), Box<dyn std::error::Error>> {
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
    Ok(())
}

#[cfg(test)]
fn profile_selection_survives_polling_and_review(
    runtime: &SnapshotRuntime,
) -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::Key;
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut state, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut state, &mut history, false);
    state.automation.config_revision = 12;
    view::render(&ui, &state, "profiles", &history, 1);
    let draft = profiles::Draft::open(&ui, &state, None)?;
    runtime.render(window)?;
    runtime.click(&runtime.find_by_id(window, "profile-name")?)?;
    runtime.type_text(window, "Meetings")?;
    runtime.press_key(window, Key::Tab)?;
    runtime.press_key(window, Key::UpArrow)?;
    runtime.render(window)?;
    assert_eq!(ui.get_profile_fields().row_data(0).unwrap().selected, 0);
    ui.set_preview("Meetings".into());
    view::render(&ui, &state, "profiles", &history, 1);
    runtime.render(window)?;
    ui.set_preview("".into());
    runtime.render(window)?;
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

#[cfg(test)]
fn dual_battery_profiles_keep_their_slot_assignments(
    runtime: &SnapshotRuntime,
) -> Result<(), Box<dyn std::error::Error>> {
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
    Ok(())
}

#[cfg(test)]
fn threshold_editor_preserves_its_fields(
    runtime: &SnapshotRuntime,
) -> Result<(), Box<dyn std::error::Error>> {
    use slint::platform::Key;
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut state, history) = fixture::sample()?;
    fixture::thinkpad(&mut state);
    view::render(&ui, &state, "battery", &history, 1);
    ui.set_editor("battery_charge_threshold".into());
    runtime.render(window)?;
    runtime.click(&runtime.find_by_id(window, "charge-start")?)?;
    runtime.type_text(window, "40")?;
    runtime.press_key(window, Key::Tab)?;
    runtime.type_text(window, "85")?;
    let fields = ui.get_edit_fields();
    assert_eq!(fields.value, "40");
    assert_eq!(fields.upper, "85");
    view::render(&ui, &state, "battery", &history, 1);
    runtime.render(window)?;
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
    Ok(())
}

#[cfg(test)]
fn customize_the_tray_without_touching_hardware(
    runtime: &SnapshotRuntime,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::{cell::Cell, rc::Rc};
    let ui = view::new_flyout()?;
    let window = ui.window();
    runtime.set_size(window, (360, 498), 1.)?;
    let (mut snapshot, mut history) = fixture::sample()?;
    fixture::quick_panel(&mut snapshot, &mut history, false);
    let weak = ui.as_weak();
    ui.on_arrange(move |key, action| {
        let panel = weak.unwrap();
        let saved = view::shortcuts::edit(&panel, &key, &action).unwrap();
        view::shortcuts::install(&panel, &saved);
    });
    ui.on_submit(|_| panic!("Layout actions must never issue a hardware request"));
    let render = |page| {
        view::render(&ui, &snapshot, page, &history, 1);
        runtime.render(window).map(|_| ())
    };
    let click = |id| runtime.click(&runtime.find_by_id(window, id)?);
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
    ui.set_available_height(498.);
    runtime.set_size(window, (360, 498), 1.)?;
    render("settings")?;
    render("shortcuts")?;
    assert_eq!(ui.get_home_visible().row_count(), 6);
    click("shortcut-up-gpu_switch/")?;
    render("shortcuts")?;
    assert_eq!(
        ui.get_home_visible().row_data(0).unwrap().kind,
        "gpu_switch"
    );
    click("shortcut-toggle-gpu_switch/")?;
    render("overview")?;
    assert!(runtime.find_by_id(window, "quick-details-gpu").is_err());
    assert_eq!(ui.get_home_visible().row_count(), 5);
    render("gpu")?;
    assert_eq!(ui.get_page(), "gpu");
    assert_eq!(ui.get_data().graphics.choices.row_count(), 4);
    render("shortcuts")?;
    click("shortcut-reset")?;
    render("overview")?;
    assert_eq!(
        ui.get_home_visible().row_data(0).unwrap().kind,
        "performance_profile"
    );
    assert!(runtime.find_by_id(window, "quick-details-gpu").is_ok());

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

#[cfg(test)]
fn tray_preferences_and_compact_layout(
    runtime: &SnapshotRuntime,
) -> Result<(), Box<dyn std::error::Error>> {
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
    let card = card::Specs::capture(&state).card(&ui);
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
    ui.set_share_saved("Owls-Memory-1000000000000.png".into());
    ui.set_share_status("saved".into());
    ui.set_exporting(true);
    runtime.render(window)?;
    for id in ["share-path", "share-folder", "share-image"] {
        assert!(!find(id)?.is_enabled());
    }
    ui.set_exporting(false);
    // Keep the last file accessible after switching away from its preview.
    ui.set_share_status("".into());
    for language in ["en", "zh"] {
        slint::select_bundled_translation(language)?;
        runtime.render(window)?;
        for id in ["share-folder", "share-path"] {
            let button = find(id)?;
            let bounds = button.bounds();
            assert!(bounds.x + bounds.width <= 360.0 && bounds.y + bounds.height <= 498.0);
            runtime.click(&button)?;
        }
        assert_eq!(actions.take(), ["folder", "path"]);
    }
    slint::select_bundled_translation("en")?;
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
    let show = |state: &Snapshot| -> Result<(), Box<dyn std::error::Error>> {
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
    let slider = find("quick-brightness")?;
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
    assert!(changes.borrow().is_empty());
    runtime.press_key(window, slint::platform::Key::Escape)?;
    assert!(find("level-keyboard").is_err() && find("quick-monitor").is_ok());
    runtime.press_key(window, slint::platform::Key::Return)?;
    assert!(changes.borrow().is_empty());
    runtime.press_key(window, slint::platform::Key::Home)?;
    runtime.press_key(window, slint::platform::Key::Return)?;
    expect("display_brightness", "internal", json!(10));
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
    let pages = Rc::new(RefCell::new(Vec::new()));
    let log = pages.clone();
    ui.on_navigate(move |page| log.borrow_mut().push(page.to_string()));
    click("quick-details-gpu")?;
    click("quick-monitor")?;
    click("footer-share")?;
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
    Ok(())
}

#[cfg(test)]
fn update_controls_respect_proxy_edits_and_consent(
    runtime: &SnapshotRuntime,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::{cell::RefCell, rc::Rc};

    let ui = view::new_flyout()?;
    ui.set_page("updates".into());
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
    assert_eq!(ui.get_http_proxy(), EXAMPLE_PROXY);
    assert!(ui.get_unsaved_proxy());
    runtime.render(window)?;
    click("update-revert")?;
    assert!(!ui.get_unsaved_proxy());
    runtime.render(window)?;
    click("update-clear")?;
    click("update-save")?;
    assert!(ui.get_http_proxy().is_empty());
    let before = find("update-install")?.bounds().y;
    click("update-sha")?;
    runtime.render(window)?;
    assert!(find("update-install")?.bounds().y > before);
    assert!(actions.borrow().is_empty());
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
