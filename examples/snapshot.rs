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
#[path = "../src/ui/plan.rs"]
mod plan;
#[path = "../src/ui/processes.rs"]
mod processes;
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
const GPU_IN_USE: &str =
    "The discrete GPU is in use. Check GPU processes and close the applications first";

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
                "tray-gpu-options",
                "tray-level-editor",
                "tray-backlight-options",
                "tray-hidden",
                "tray-busy",
                "tray-applied",
                "tray-rog",
                "tray-rog-battery",
                "rog-performance",
                "rog-light",
                "rog-backlight",
                "tray-authorize",
                "tray-local",
                "tray-offline",
                "tools-offline",
                "profiles-local",
                "profiles-denied",
                "monitoring-battery",
                "updates-repair",
                "search-offline",
                "tray-empty",
                "tray-other",
                "tray-auto",
                "tray-rule-error",
                "tray-undo",
                "tray-keyboard",
                "tray-drag",
                "graphics-review",
                "graphics-blocked",
                "gpu-processes",
                "about",
                "all",
                "search",
                "tray-gpu",
                "review",
                "profile-review",
                "brightness-review",
                "last-change",
                "recent-changes",
                "diagnostics",
                "quit",
                "settings-windows",
                "settings-error",
                "profile-recovery",
                "updates",
                "updates-proxy",
                "profiles",
                "profile-editor",
                "profile-limits",
                "discard",
                "restart",
                "shortcuts",
                "automation",
                "rule-error",
                "rule-editor",
                "charge-editor",
                "charge-recovery",
                "color-editor",
                "level-editor",
                "power-editor",
                "share",
                "share-text",
                "share-essentials",
                "share-options",
                "share-memory",
                "share-mixed",
                "share-empty",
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
            "search" | "tools-offline" | "search-offline" => "all",
            "tray" | "tray-rog" | "tray-rog-battery" | "tray-local" | "tray-undo"
            | "tray-authorize" | "tray-offline" | "tray-hot" | "review" | "tray-auto"
            | "tray-keyboard" | "graphics-review" | "tray-hidden" | "tray-busy"
            | "tray-applied" | "tray-rule-error" | "tray-drag" | "tray-other" | "tray-empty" => {
                "overview"
            }
            "tray-gpu" | "tray-gpu-enable" | "tray-gpu-local" | "tray-gpu-unknown"
            | "tray-gpu-ac" | "graphics-blocked" | "gpu-processes" => "gpu",
            "tray-display" | "level-editor" => "display",
            "tray-power" | "power-editor" => "performance",
            "rog-performance" => "performance",
            "rog-light" | "rog-backlight" => "light",
            "rule-editor" | "rule-error" => "automation",
            "monitoring-battery" => "monitoring",
            "profiles-local" | "profiles-denied" | "profile-editor" | "profile-limits"
            | "profile-recovery" | "discard" => "profiles",
            "settings-windows" | "settings-error" => "settings",
            "quit" | "brightness-review" | "profile-review" | "last-change" | "recent-changes" => {
                "overview"
            }
            "charge-editor" | "charge-recovery" => "battery",
            "color-editor" => "light",
            "tray-update" | "tray-gpu-options" | "tray-backlight-options" | "tray-level-editor" => {
                "overview"
            }
            "share-memory" | "share-mixed" | "share-empty" | "share-options" | "share-text"
            | "share-essentials" => "share",
            "restart" | "updates" | "updates-managed" | "updates-manual" | "updates-error"
            | "updates-progress" | "updates-proxy" | "updates-repair" => "updates",
            page => page,
        };
        let (mut snapshot, mut history) = fixture::sample()?;
        if options.strix || name == "color-editor" {
            fixture::strix(&mut snapshot);
        } else if options.thinkpad
            || matches!(name, "charge-editor" | "charge-recovery" | "profile-limits")
        {
            fixture::thinkpad(&mut snapshot);
            fixture::laptop_controls(&mut snapshot);
            if name == "profile-limits" {
                for cap in &mut snapshot.capabilities {
                    if cap.kind == "battery_charge_threshold" {
                        cap.step = Some(5);
                    }
                }
            }
            if name == "charge-recovery" {
                fixture::temporary_charge(&mut snapshot);
            }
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
        let linux_local = matches!(
            name,
            "tray-local" | "tray-gpu-local" | "profiles-local" | "profiles-denied"
        );
        if matches!(name, "tray-empty" | "tray-other") {
            snapshot.capabilities.clear();
            if name == "tray-other" {
                snapshot.capabilities.push(core::Capability {
                    id: "mock.touchpad".into(),
                    kind: "touchpad".into(),
                    device: "touchpad".into(),
                    current: true.into(),
                    status: core::Status::Available,
                    writable: true,
                    readable: true,
                    verified: true,
                    ..Default::default()
                });
            }
        }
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
            if name == "share-mixed" {
                let second = &mut snapshot.memory.modules[3];
                second.dram_manufacturer = "Samsung".into();
                second.size_bytes = Some(32 << 30);
            }
            snapshot.storage = hardware::storage();
        }
        let ui = view::new_flyout()?;
        ui.on_valid_proxy(|text| text.trim().is_empty() || text.trim() == EXAMPLE_PROXY);
        let disconnected = matches!(name, "tray-offline" | "tools-offline" | "search-offline");
        ui.set_can_start_service(linux_local || disconnected);
        if name == "profiles-denied" {
            ui.set_service_error("service_permission".into());
        }
        if name == "monitoring-battery" {
            ui.set_sample_interval_ms(30_000);
            history = history::History::default();
            history.expect_poll(30_000);
            for offset in [0., 1., -1.] {
                snapshot.timestamp += 30_000;
                for sensor in &mut snapshot.sensors {
                    sensor.timestamp = snapshot.timestamp;
                    sensor.value = sensor.value.map(|v| v + offset);
                }
                history.push(&snapshot);
            }
        }
        if matches!(
            name,
            "tray-auto" | "tray-undo" | "graphics-review" | "tray-keyboard"
        ) {
            office_rule(&mut snapshot, name == "tray-undo");
        }
        if page == "profiles" {
            snapshot.automation.config_revision = 1;
            if name == "profiles" {
                snapshot.profiles.push("Travel".into());
                office_rule(&mut snapshot, false);
            }
        }
        let failed_rule = matches!(name, "rule-error" | "tray-rule-error");
        if failed_rule {
            office_rule(&mut snapshot, false);
        }
        if page == "automation" || failed_rule {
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
                error: failed_rule.then(|| "Readback mismatch".into()),
            });
            if name == "rule-error" {
                ui.set_target(Target {
                    kind: "rule".into(),
                    device: "Travel".into(),
                });
            }
        }
        if matches!(name, "tray-power" | "power-editor") && !options.thinkpad && !options.strix {
            fixture::flow_power(&mut snapshot);
        }
        if !options.thinkpad && !options.strix {
            match name {
                "rog-light" => fixture::rog_tray(&mut snapshot, true),
                "rog-backlight" | "tray-backlight-options" => fixture::rog_backlight(&mut snapshot),
                "tray-rog" | "rog-performance" => fixture::rog_compatibility(&mut snapshot),
                "tray-rog-battery" => {
                    fixture::rog_compatibility(&mut snapshot);
                    snapshot.ac_connected = Some(false);
                    for cap in &mut snapshot.capabilities {
                        if cap.kind == "thermal_profile" {
                            cap.choices.retain(|mode| mode != "turbo");
                        }
                    }
                }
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
        ui.set_admin_startup_available(name == "settings-windows");
        ui.set_close_to_tray(true);
        ui.set_language(language.into());
        ui.set_theme(theme.into());
        ui.set_app_version(env!("CARGO_PKG_VERSION").into());
        if matches!(
            name,
            "updates" | "updates-managed" | "tray-update" | "restart"
        ) {
            let notes = "Improved tray placement, GPU mode switching and battery readings.";
            if name == "updates-managed" {
                ui.set_update_state("managed".into());
            } else {
                ui.set_update_state("available".into());
                ui.set_update_sha("0123456789abcdef".repeat(4).into());
                ui.set_update_size("12.5 MiB".into());
            }
            ui.set_update_version("0.2.0".into());
            ui.set_update_notes(notes.into());
            ui.set_check_updates(true);
            ui.set_http_proxy(EXAMPLE_PROXY.into());
            ui.set_proxy_draft(EXAMPLE_PROXY.into());
        } else if name == "updates-repair" {
            ui.set_settings_failed(true);
            ui.set_proxy_draft(EXAMPLE_PROXY.into());
        } else if name == "updates-proxy" {
            ui.set_proxy_draft(EXAMPLE_PROXY.into());
            ui.set_proxy_test("ok".into());
        } else if name == "updates-manual" {
            ui.set_update_state("manual".into());
        } else if name == "updates-error" {
            ui.set_update_state("error".into());
            ui.set_update_error("network".into());
        } else if name == "updates-progress" {
            ui.set_update_state("downloading".into());
            ui.set_update_size("12.5 MiB".into());
            ui.set_update_progress(64);
        }
        ui.set_expanded(options.expanded);
        let width = ui.get_panel_width().round() as u32;
        runtime.set_size(ui.window(), (width, 440), scale)?;
        if name == "tools-offline" {
            receipt::record(&ui, brightness_report());
        }
        if disconnected {
            ui.set_page(page.into());
            directory::render(&ui, None);
            if name == "search-offline" {
                ui.set_tool_query("brightness".into());
            }
        } else {
            view::render(&ui, &snapshot, page, &history, 1);
        }
        match name {
            "search" => ui.set_tool_query("display".into()),
            "tray-gpu-options" => ui.set_picker("gpu_switch/".into()),
            "tray-backlight-options" => ui.set_picker("keyboard_backlight/keyboard".into()),
            _ => {}
        }
        if matches!(name, "shortcuts" | "tray-hidden") {
            let visible = ui.get_home_visible();
            let count = if name == "shortcuts" {
                1
            } else {
                visible.row_count()
            };
            view::shortcuts::bind(&ui, view::shortcuts::install);
            for item in visible.iter().take(count) {
                ui.global::<QuickControls>()
                    .invoke_arrange(item.key, "hide".into());
            }
            view::render(&ui, &snapshot, page, &history, 1);
        }
        if name == "tray-busy" {
            ui.set_activity(Activity::Preview);
        }
        if name == "rog-backlight" && !options.thinkpad && !options.strix {
            let action = core::Action::Set {
                change: core::Change {
                    kind: "keyboard_backlight".into(),
                    device: Some("keyboard".into()),
                    value: 2.into(),
                },
            };
            let mut response =
                core::Response::new(12, "Request accepted. Hardware readback unavailable.");
            response.outcome = Some(core::Outcome::AcceptedWithoutReadback);
            response.data = serde_json::json!([{
                "kind":"keyboard_backlight", "device":"keyboard", "status":"unverified",
                "desired":2, "command":true
            }]);
            response.snapshot = Some(snapshot.clone());
            let report = receipt::report(&action, &response);
            assert!(!report.needs_attention(&response));
            ui.set_message(report.status.clone());
            receipt::record(&ui, report);
        }
        if name == "tray-applied" {
            let cap = snapshot
                .capabilities
                .iter()
                .find(|cap| {
                    cap.writable
                        && cap.readable
                        && !cap.current.is_null()
                        && ui.get_home_visible().iter().any(|item| {
                            item.kind == cap.kind.as_str()
                                && (item.device.is_empty() || item.device == cap.device.as_str())
                        })
                })
                .ok_or("No readable shortcut on the simulated device")?;
            let action = core::Action::Set {
                change: core::Change {
                    kind: cap.kind.clone(),
                    device: Some(cap.device.clone()),
                    value: cap.current.clone(),
                },
            };
            let mut response = core::Response::new(0, "Verified");
            response.data = serde_json::json!([{
                "kind":cap.kind, "device":cap.device, "desired":cap.current,
                "actual":cap.current, "unit":cap.unit, "status":"verified"
            }]);
            response.snapshot = Some(snapshot.clone());
            let report = receipt::report(&action, &response);
            ui.set_message(report.status.clone());
            receipt::record(&ui, report);
        }
        if page == "share" && name != "share-empty" {
            ui.set_share_options(ShareOptions {
                essentials: name == "share-essentials",
                memory: matches!(name, "share-memory" | "share-mixed"),
                die: if snapshot.memory.modules.is_empty() || name == "share-mixed" {
                    ""
                } else {
                    "A"
                }
                .into(),
                ..Default::default()
            });
            let card = card::Specs::capture(&snapshot).card(&ui);
            ui.set_share_text(card.text().into());
            let (pixels, preview) = card.render((ui.get_share_size() * scale).round() as u32)?;
            ui.set_share_picture(card::preview(&preview));
            std::fs::create_dir_all(&output)?;
            std::fs::write(
                output.join(format!("{name}-card.png")),
                pixels.encode_png()?,
            )?;
            println!("{}", card.text());
        }
        let _profile = if matches!(
            name,
            "profile-editor" | "profile-limits" | "profile-recovery" | "discard"
        ) {
            let draft = profiles::Draft::open(&ui, &snapshot, None)?;
            let mut fields = ui.get_edit_fields();
            fields.value = "Work day".into();
            ui.set_edit_fields(fields);
            if name == "profile-limits" {
                let rows = ui.get_profile_fields();
                let mut pack = rows.row_data(0).ok_or("Missing charge thresholds")?;
                pack.selected = pack.custom;
                pack.start = "42".into();
                pack.stop = "87".into();
                rows.set_row_data(0, pack);
            } else {
                draft.action("Work day", &snapshot)?;
            }
            if name == "discard" {
                ui.set_decision(Decision::Discard);
            }
            if name == "profile-recovery" {
                ui.set_can_start_service(true);
                ui.set_simulated(false);
                ui.set_local(true);
                ui.set_draft_blocked(true);
            }
            Some(draft)
        } else {
            None
        };
        if name == "settings-error" {
            ui.set_error("settings_write_error".into());
        }
        if name == "restart" {
            ui.set_decision(Decision::Update);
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
        if name == "graphics-blocked" {
            ui.set_error(GPU_IN_USE.into());
            ui.set_preview(ui.global::<Words>().invoke_title(ui.get_error()));
        }
        if name == "gpu-processes" {
            ui.set_gpu_clients(gpu_processes(&snapshot));
        }
        if name == "recent-changes" {
            receipt::record(&ui, partial_report());
            receipt::record(&ui, brightness_report());
            ui.set_result_view(ResultView::History);
        } else if name == "last-change" {
            receipt::record(&ui, partial_report());
            ui.set_result_view(ResultView::History);
        }
        if name == "brightness-review" {
            brightness_review(&ui);
        }
        if matches!(name, "review" | "profile-review") {
            hardware_review(&ui, name == "profile-review");
        }
        // Keep the live validation context until the editor is rendered.
        let _draft = if matches!(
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
            } else if name == "rule-editor" {
                assert_eq!(
                    ui.invoke_check_rule(ui.get_edit_fields()),
                    "Rule is unchanged"
                );
            } else {
                if name == "level-editor" {
                    let mut fields = ui.get_edit_fields();
                    fields.selection = 41;
                    ui.set_edit_fields(fields);
                } else if name == "charge-editor" {
                    let mut fields = ui.get_edit_fields();
                    fields.value = "55".into();
                    fields.upper = "90".into();
                    ui.set_edit_fields(fields);
                }
                draft.action(&ui.get_edit_fields(), &snapshot)?;
            }
            Some(draft)
        } else if name == "tray-level-editor" {
            let brightness = ui
                .get_data()
                .shortcuts
                .iter()
                .find(|row| row.name == "display_brightness")
                .ok_or("Brightness unavailable on the simulated device")?;
            Some(editor::Draft::open(
                &ui,
                &snapshot,
                serde_json::from_str(&brightness.edit_token)?,
            )?)
        } else if name == "color-editor" {
            let draft = open_color_editor(&ui, &snapshot)?;
            let mut fields = ui.get_edit_fields();
            fields.value = "#8274ED".into();
            draft.action(&fields, &snapshot)?;
            ui.set_edit_fields(fields);
            Some(draft)
        } else {
            None
        };
        if ui.get_page() != page
            || ui.get_page_unavailable() && !matches!(name, "profiles-local" | "profiles-denied")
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
        if name == "charge-recovery" {
            runtime.render(ui.window())?;
            runtime.click(&runtime.find_by_id(ui.window(), "battery-details-BAT0")?)?;
        } else if name == "tray-drag" {
            runtime.render(ui.window())?;
            runtime.press(&runtime.find_by_id(ui.window(), "quick-brightness")?)?;
        } else if name == "tray-keyboard" {
            runtime.render(ui.window())?;
            runtime.click(&runtime.find_by_id(ui.window(), "quick-brightness")?)?;
            runtime.press_key(ui.window(), slint::platform::Key::Home)?;
            for _ in 0..7 {
                runtime.press_key(ui.window(), slint::platform::Key::PageUp)?;
            }
            runtime.press_key(ui.window(), slint::platform::Key::LeftArrow)?;
        }
        if matches!(name, "share-options" | "share-text") {
            runtime.render(ui.window())?;
            let button = if name == "share-options" {
                name
            } else {
                "share-format"
            };
            runtime.click(&runtime.find_by_id(ui.window(), button)?)?;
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

fn hardware_review(ui: &Flyout, profile: bool) {
    let mut reply = core::Response::new(0, "Preview");
    let mut rows = vec![serde_json::json!({
        "kind":"performance_profile", "device":"system", "previous":"balanced", "desired":"quiet"
    })];
    if profile {
        rows[0]["override_minutes"] = serde_json::json!(15);
        rows.extend([
            serde_json::json!({"kind":"battery_charge_threshold", "device":"BAT0", "status":"preview","previous":[40,80], "desired":[40,80]}),
            serde_json::json!({"kind":"display_refresh_rate", "device":"internal", "previous":120, "desired":60, "unit":"Hz"}),
        ]);
    }
    reply.data = serde_json::Value::Array(rows);
    ui.set_plan(plan::build(ui, profile.then_some("Travel"), &reply));
    ui.set_risky(profile);
    ui.set_confirmable(true);
}

fn brightness_report() -> ChangeReport {
    let mut reply = core::Response::new(0, "Verified");
    reply.snapshot = Some(core::Snapshot {
        timestamp: 13_725_000,
        ..Default::default()
    });
    reply.data = serde_json::json!([{
        "kind": "display_brightness", "device": "internal", "status": "verified",
        "previous": 45, "desired": 70, "actual": 70
    }]);
    receipt::report(
        &core::Action::Set {
            change: core::Change {
                kind: "display_brightness".into(),
                device: Some("internal".into()),
                value: 70.into(),
            },
        },
        &reply,
    )
}

fn partial_report() -> ChangeReport {
    let mut reply = core::Response::new(10, "Readback mismatch");
    reply.snapshot = Some(core::Snapshot {
        timestamp: 13_660_000,
        ..Default::default()
    });
    reply.data = serde_json::json!([
        {"kind":"battery_charge_threshold","device":"BAT0","status":"restored","previous":[40,80],"desired":[40,85],"actual":[40,80]},
        {"kind":"battery_charge_threshold","device":"BAT1","status":"unverified","previous":[40,80],"desired":[55,90],"actual":[55,80],"error":"Readback mismatch"},
        {"kind":"display_refresh_rate","device":"internal","status":"skipped","desired":120}
    ]);
    receipt::report(
        &core::Action::ProfileApply {
            name: "Travel".into(),
        },
        &reply,
    )
}

fn gpu_processes(snapshot: &core::Snapshot) -> GpuClients {
    let mut reply = core::Response::new(0, "OK");
    reply.data = serde_json::json!([
        {"pid": 2804, "name": "Game.exe", "device": "gpu", "integrated": false},
        {"pid": 4892, "name": "Video Editor.exe", "device": "gpu", "integrated": false},
        {"pid": 6044, "name": "Browser.exe", "device": "igpu", "integrated": true}
    ]);
    processes::report(Some(snapshot), &reply)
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
        values: view::model((1..=100).map(|n| n as f32)),
        labels: view::model((1..=100).map(|n| format!("{n}%").into())),
        current: 74,
        checked: 39,
        selection: 39,
    });
    ui.set_preview(title);
    ui.set_confirmable(true);
}

#[cfg(test)]
mod scenarios;
