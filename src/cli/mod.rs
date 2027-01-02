mod args;
mod completions;
mod export;
mod output;
mod request;
mod service;
mod views;

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use crate::core::{Action, Failure, Request, Response};
use crate::i18n::{self, text};
pub(crate) use args::{Cli, Command};
use args::{Options, Sensors, Service};
use output::{Context, envelope};
use serde_json::{Value, json};

// A non-interactive caller needs instructions. A user who declined the
// preview already saw it and should receive an explicit cancellation.
fn confirm(response: &Response) -> Option<bool> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return None;
    }
    let mut out = io::stderr().lock();
    output::review(&mut out, response).ok()?;
    write!(
        out,
        "{}",
        text(
            "Type yes to apply, or press Enter to cancel: ",
            "输入 yes 应用更改，或按回车取消："
        )
    )
    .ok()?;
    out.flush().ok()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input).ok()?;
    Some(input.trim() == "yes")
}

// Desktop lighting and laptop keyboards use different transports. Resolve
// only an unambiguous keyboard before choosing the motherboard HID client.
fn resolve_keyboard(action: &mut Action, state: &crate::core::Snapshot) {
    if let Action::Set { change } = action
        && matches!(change.kind.as_str(), "rgb_color" | "rgb_effect")
        && change.device.is_none()
        && !state.simulated
        && state.device.kind == "laptop"
    {
        let mut channels = state.capabilities.iter().filter(|c| c.kind == change.kind);
        if let Some(cap) = channels.next()
            && cap.device == "keyboard"
            && channels.next().is_none()
        {
            change.device = Some(cap.device.clone());
        }
    }
}

/// On Windows these switches are firmware policies. Preserve their BIOS key,
/// advertised spelling and mandatory interactive review in the CLI.
#[cfg(any(windows, test))]
fn resolve_pointer(action: &mut Action, state: &crate::core::Snapshot) {
    let Action::Set { change } = action else {
        return;
    };
    let key = match change.kind.as_str() {
        "trackpoint" => "TrackPoint",
        "touchpad" => "TouchPad",
        _ => return,
    };
    if state.simulated || change.device.as_deref().is_some_and(|d| d != key) {
        return;
    }
    let Some(bios) = state.capabilities.iter().find(|c| {
        c.kind == "firmware"
            && c.controller == "Lenovo BIOS WMI"
            && c.device == key
            && c.source == "Lenovo_BiosSetting"
    }) else {
        return;
    };
    let value = match change.value.as_bool() {
        Some(false) => "Disable",
        Some(true) if bios.choices.iter().any(|v| v == "Automatic") => "Automatic",
        Some(true) => "Enable",
        None => return,
    };
    change.kind = "firmware".into();
    change.device = Some(key.into());
    change.value = json!(value);
}

async fn exchange(mut request: Request, cmd: &Command, opts: &Options) -> Response {
    let timeout = Duration::from_secs(opts.timeout);
    if !crate::ipc::session()
        && matches!(&request.action, Action::Set { change } if (matches!(change.kind.as_str(), "rgb_color" | "rgb_effect") && change.device.is_none())
            || (cfg!(windows) && matches!(change.kind.as_str(), "trackpoint" | "touchpad")))
        && let Some(state) = crate::client::call(Request::new(Action::Status), timeout)
            .await
            .snapshot
    {
        resolve_keyboard(&mut request.action, &state);
        #[cfg(windows)]
        resolve_pointer(&mut request.action, &state);
    }
    let firmware = matches!(&request.action, Action::Set {change} if change.kind == "firmware")
        && !opts.dry_run;
    let graphics = matches!(&request.action, Action::Set { change } if change.kind == "gpu_switch")
        && !opts.dry_run;
    let refresh = matches!(&request.action, Action::Set{change} if change.kind=="display_refresh_rate")
        && !opts.dry_run
        && !crate::ipc::session();
    #[cfg(target_os = "linux")]
    {
        request.interactive = io::stdin().is_terminal() && io::stderr().is_terminal() && !opts.json;
    }
    // Ask the provider which controls need review before requesting Polkit
    // authorization. The same keyboard command can also have a readable ABI.
    let laptop = !opts.dry_run
        && !crate::ipc::session()
        && matches!(&request.action,
        Action::Set { change } if matches!(change.kind.as_str(), "cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target" | "thermal_profile" | "fan_mode")
            || (matches!(change.kind.as_str(), "rgb_color" | "rgb_effect") && change.device.as_deref() == Some("keyboard"))
            || (cfg!(windows) && matches!(change.kind.as_str(), "keyboard_backlight" | "battery_charge_limit")));
    let mut first = request.clone();
    if firmware || graphics || refresh || laptop {
        first.dry_run = true;
        first.confirmed = false;
    }
    let mut response = if matches!(cmd, Command::Service { .. }) {
        crate::client::service_call(first, timeout).await
    } else {
        crate::client::call(first, timeout).await
    };
    // A GPU-only profile can return the same preflight as a direct switch.
    let profile_gpu = matches!(request.action, Action::ProfileApply { .. })
        && response.code == 11
        && !opts.dry_run
        && matches!(response.data.as_array().map(Vec::as_slice), Some([row]) if row["kind"] == "gpu_switch");
    let strix = matches!(&request.action,Action::Set{change} if matches!(change.kind.as_str(),"fan_curve"|"pump_mode"))
        && response.code == 11
        && response.data[0]["pwm_points"].is_array()
        && !opts.dry_run;
    // Write-only commands and manual power or fan settings always require a
    // fresh revision and an interactive review, even when --yes was passed.
    let manual = (response.code == 11 || (laptop && response.success))
        && response.data[0]["manual_only"] == true
        && !opts.dry_run;
    if (manual || (laptop && response.success))
        && let Action::Set { change } = &request.action
        && change.kind == "thermal_profile"
        && !matches!(
            (response.snapshot.as_ref(), response.data.as_array().map(Vec::as_slice)),
            (Some(state), Some([row])) if crate::core::safety::matches_change_preview(state, change, row)
        )
    {
        return Response::new(
            12,
            "Settings changed after preview. Review the current values.",
        );
    }
    if laptop && response.success && !manual {
        request.expected_revision = response.snapshot.as_ref().map(|s| s.revision);
        return crate::client::call(request, timeout).await;
    }
    let needs_confirmation = if strix || manual {
        true
    } else if firmware || graphics || refresh {
        response.success
    } else {
        profile_gpu || (response.code == 11 && !opts.dry_run && !request.confirmed)
    };
    if needs_confirmation {
        let revision = response.snapshot.as_ref().map(|s| s.revision);
        if graphics && !crate::core::safety::valid_gpu_preview(&request, &response) {
            return Response::new(12, "GPU preflight did not verify the requested mode");
        }
        let gpu_change = graphics || profile_gpu;
        let bios_gpu = crate::core::safety::firmware_graphics_request(&mut request, &response);
        if refresh && !crate::core::safety::valid_refresh_preview(&request, &response) {
            return Response::new(12, "Display preflight did not verify this refresh rate");
        }
        let approval = if (gpu_change || refresh || strix) && opts.yes && !bios_gpu {
            Some(true)
        } else if opts.json {
            None
        } else {
            confirm(&response)
        };
        if approval == Some(false) {
            return Response::new(
                11,
                text(
                    "Cancelled. No changes were applied.",
                    "已取消，未应用任何更改。",
                ),
            );
        }
        if approval.is_none() {
            response.success = false;
            response.outcome = Some(crate::core::Outcome::Blocked);
            response.code = 11;
            response.message = if bios_gpu {
                "ThinkPad graphics uses the BIOS. Review the preview and confirm in an interactive terminal"
            } else if strix {
                "Review the STRIX PWM points with --dry-run before using --yes or confirming interactively"
            } else if refresh {
                "Review with --dry-run, confirm interactively or with --yes, then confirm in the desktop countdown"
            } else if gpu_change {
                "Review the GPU change with --dry-run, then confirm interactively or with --yes"
            } else {
                "Confirmation required. Review with --dry-run and use an interactive terminal"
            }
            .into();
            return response;
        }
        request.expected_revision = revision;
        request.confirmed = true;
        response = if refresh {
            crate::client::call(request, timeout + Duration::from_secs(35)).await
        } else if matches!(
            request.action,
            Action::Set { .. } | Action::FirmwareGraphics { .. }
        ) {
            crate::client::call(request, timeout).await
        } else {
            crate::client::service_call(request, timeout).await
        };
    }
    response
}

async fn execute(cmd: &Command, opts: &Options) -> Result<(Value, Context), Failure> {
    match cmd {
        Command::Completions { shell } => {
            return Ok((
                envelope(json!({"script": completions::script(shell)}), 0, ""),
                Context::Plain,
            ));
        }
        Command::Service {
            action: Some(action @ (Service::Start | Service::Stop | Service::Restart)),
        } => {
            let message = service::manage(action, opts).await?;
            return Ok((
                envelope(json!({"dry_run":opts.dry_run}), 0, &message),
                Context::Plain,
            ));
        }
        _ => {}
    }
    let request = request::build(cmd, opts)?;
    let query = matches!(request.action, Action::Status | Action::Probe);
    let direct_gpu =
        matches!(&request.action, Action::Set { change } if change.kind == "gpu_switch");
    let hardware = request.action.controls_hardware();
    let target = match &request.action {
        Action::Set { change } if !opts.json && !opts.quiet => Some(change.kind.clone()),
        _ => None,
    };
    let start = Instant::now();
    let reply = exchange(request, cmd, opts).await;
    if opts.verbose {
        eprintln!(
            "{} {} ms",
            text("Total elapsed time", "总耗时"),
            start.elapsed().as_millis()
        );
    }
    let gpu_change = direct_gpu
        || matches!(reply.data.as_array().map(Vec::as_slice), Some([row]) if row["kind"] == "gpu_switch");
    if matches!(cmd, Command::Doctor { .. }) && matches!(reply.code, 5 | 9) {
        // A transport error may include a user's home directory or session bus address.
        let mut result = envelope(
            json!({
                "owls_version": env!("CARGO_PKG_VERSION"), "os": std::env::consts::OS,
                "service": "unavailable", "dry_run": opts.dry_run,
            }),
            reply.code,
            "Cannot reach the Owls service. Hardware diagnostics unavailable",
        );
        if !opts.dry_run {
            export::save(cmd, &mut result)?;
        }
        return Ok((result, Context::Plain));
    }
    let context = if opts.json {
        Context::Plain
    } else {
        Context::from_reply(cmd, target.as_deref(), &reply)
    };
    let mut body = if query && reply.success {
        let snapshot = reply
            .snapshot
            .ok_or_else(|| Failure::new(12, "Missing state in response"))?;
        views::select(cmd, snapshot, opts.device.as_deref())?
    } else {
        let mut body = json!({"data": reply.data});
        if hardware && !opts.dry_run {
            body["outcome"] = json!(reply.outcome());
        }
        if let Some(s) = &reply.snapshot {
            body["simulated"] = json!(s.simulated);
            body["timestamp"] = json!(s.timestamp);
            if gpu_change {
                views::graphics(&mut body, s);
            }
        }
        body
    };
    if opts.dry_run {
        body["dry_run"] = json!(true);
    }
    if gpu_change
        && (opts.dry_run || reply.code == 7 || (reply.code == 11 && !reply.data.is_null()))
    {
        body["warning"] = json!(output::GPU_WARNING);
    }
    let mut result = envelope(body, reply.code, &reply.message);
    if reply.success && !opts.dry_run {
        export::save(cmd, &mut result)?;
    }
    Ok((result, context))
}

fn emit(result: &Value, context: &Context, as_json: bool, quiet: bool) -> io::Result<()> {
    if as_json {
        writeln!(io::stdout().lock(), "{result}")
    } else if result["success"] == false
        && !serde_json::from_value::<crate::core::Outcome>(result["outcome"].clone())
            .is_ok_and(crate::core::Outcome::is_pending)
    {
        output::human(&mut io::stderr().lock(), result, quiet, context)
    } else {
        output::human(&mut io::stdout().lock(), result, quiet, context)
    }
}

#[tokio::main(flavor = "current_thread")]
pub(crate) async fn run(cli: Cli) -> u8 {
    let opts = cli.options;
    let command = cli.command.unwrap_or_default();
    let sampling = match &command {
        Command::Monitor { sampling, .. }
        | Command::Sensors {
            action: Some(Sensors::Watch(sampling)),
        } => Some(sampling),
        _ => None,
    };
    let mut timer = sampling.map(|s| {
        let mut timer = tokio::time::interval(Duration::from_secs(s.interval));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        timer
    });
    let cancelled = tokio::signal::ctrl_c();
    tokio::pin!(cancelled);
    let mut count = 0;
    loop {
        let next_sample = async {
            if let Some(t) = &mut timer {
                t.tick().await;
            }
            execute(&command, &opts).await
        };
        let (result, context) = tokio::select! {
            _ = &mut cancelled, if sampling.is_some() => return 0,
            sample = next_sample => sample.unwrap_or_else(|err| (envelope(json!({}), err.code, &err.message), Context::Plain)),
        };
        let code = result["code"].as_u64().unwrap_or(1) as u8;
        if let Err(e) = emit(&result, &context, opts.json, opts.quiet) {
            return if e.kind() == io::ErrorKind::BrokenPipe {
                code
            } else {
                1
            };
        }
        let Some(sampling) = sampling else {
            return code;
        };
        count += 1;
        if code != 0 || sampling.count == Some(count) {
            return code;
        }
    }
}

pub(crate) fn parse() -> Result<Cli, ExitCode> {
    let mut words = std::env::args_os().skip(1);
    if words.next().is_some_and(|s| s == "__complete") {
        let mut stdout = io::stdout().lock();
        for candidate in args::complete(words) {
            if writeln!(stdout, "{candidate}").is_err() {
                break;
            }
        }
        return Err(ExitCode::SUCCESS);
    }
    let message = match Cli::try_parse_from(std::env::args_os()) {
        Ok(cli) => return Ok(cli),
        Err(message) => message,
    };
    let has_flag = |flag: &str| {
        std::env::args_os()
            .skip(1)
            .take_while(|s| s != "--")
            .any(|s| s == flag)
    };
    let json = has_flag("--json");
    let zh = !json && i18n::is_zh();
    let prefix = if zh { "错误：" } else { "error:" };
    let (code, message) = match message.render(zh) {
        Ok(text) => (0, text),
        Err(error) if zh => (2, format!("{prefix}{error}\n")),
        Err(error) => (2, format!("{prefix} {error}\n")),
    };
    if json {
        let _ = emit(
            &envelope(json!({}), code, &message),
            &Context::Plain,
            true,
            false,
        );
    } else if code == 0 {
        let _ = write!(io::stdout().lock(), "{message}");
    } else if io::stderr().is_terminal()
        && !has_flag("--no-color")
        && std::env::var_os("NO_COLOR").is_none()
    {
        let _ = write!(
            io::stderr().lock(),
            "\x1b[1;31m{prefix}\x1b[0m{}",
            message.trim_start_matches(prefix)
        );
    } else {
        let _ = write!(io::stderr().lock(), "{message}");
    }
    Err(ExitCode::from(code))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Capability, Change, Snapshot};

    #[test]
    fn pointer_aliases_preserve_the_firmware_permission_and_choices() {
        let mut state = Snapshot::default();
        let mut action = Action::Set {
            change: Change {
                kind: "trackpoint".into(),
                device: None,
                value: json!(true),
            },
        };
        let initial = action.clone();
        resolve_pointer(&mut action, &state);
        assert_eq!(action, initial);
        state.capabilities.push(Capability {
            kind: "firmware".into(),
            controller: "Lenovo BIOS WMI".into(),
            device: "TrackPoint".into(),
            source: "Lenovo_BiosSetting".into(),
            choices: vec!["Automatic".into(), "Disable".into()],
            ..Default::default()
        });
        resolve_pointer(&mut action, &state);
        assert!(
            matches!(action, Action::Set {change} if change.kind == "firmware"
            && change.device.as_deref() == Some("TrackPoint") && change.value == "Automatic")
        );
    }

    #[test]
    fn only_resolve_an_unambiguous_laptop_keyboard() {
        let mut state = Snapshot::default();
        state.device.kind = "laptop".into();
        let color = |device: &str| Capability {
            kind: "rgb_color".into(),
            device: device.into(),
            ..Default::default()
        };
        state.capabilities.push(color("keyboard"));
        let resolve = |s: &Snapshot, device: Option<&str>| {
            let mut action = Action::Set {
                change: Change {
                    kind: "rgb_color".into(),
                    device: device.map(str::to_owned),
                    value: json!("#112233"),
                },
            };
            resolve_keyboard(&mut action, s);
            let Action::Set { change } = action else {
                unreachable!()
            };
            change.device
        };
        assert_eq!(resolve(&state, None).as_deref(), Some("keyboard"));
        assert_eq!(
            resolve(&state, Some("motherboard")).as_deref(),
            Some("motherboard")
        );
        state.capabilities.push(color("motherboard"));
        assert_eq!(resolve(&state, None), None);

        state.capabilities.push(Capability {
            kind: "rgb_effect".into(),
            ..color("keyboard")
        });
        let mut effect = Action::Set {
            change: Change {
                kind: "rgb_effect".into(),
                device: None,
                value: json!("wave"),
            },
        };
        resolve_keyboard(&mut effect, &state);
        assert!(crate::client::laptop::request(&effect));
    }
}
