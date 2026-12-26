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
use args::{Firmware, Options, Sensors, Service};
use output::envelope;
use serde_json::{Value, json};

fn confirm(response: &Response) -> bool {
    // Only ask in an interactive terminal. Never consume a pipe or accept --yes for firmware.
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return false;
    }
    eprintln!(
        "{}",
        i18n::message(&response.message).replace(char::is_control, " ")
    );
    if let Some([change]) = response.data.as_array().map(Vec::as_slice)
        && change["kind"] == "gpu_switch"
    {
        eprintln!("{}", output::gpu_warning());
        if output::gpu_change(&mut io::stderr().lock(), change).is_err() {
            return false;
        }
    } else if response.data[0]["pwm_points"].is_array() {
        if output::row(&mut io::stderr().lock(), "data", &response.data[0]).is_err() {
            return false;
        }
    } else if !response.data.is_null() {
        eprintln!("{:#}", response.data);
    }
    if response.data[0]["save_all_bios"] == true {
        eprintln!(
            "{}",
            text(
                "Close other BIOS tools and restart before making changes. Lenovo saves all staged BIOS changes together.",
                "请关闭其他 BIOS 工具并重启后再修改。联想会一并保存所有待提交的 BIOS 更改。"
            )
        );
    }
    eprint!(
        "{}",
        text(
            "Apply this change? Type yes to confirm: ",
            "应用此更改？输入 yes 确认："
        )
    );
    let mut input = String::new();
    io::stdin().read_line(&mut input).is_ok() && input.trim() == "yes"
}

async fn exchange(mut request: Request, cmd: &Command, opts: &Options) -> Response {
    let timeout = Duration::from_secs(opts.timeout);
    let start = Instant::now();
    let firmware = matches!(
        cmd,
        Command::Firmware {
            action: Some(Firmware::Set { .. })
        }
    ) && !opts.dry_run;
    let graphics = matches!(&request.action, Action::Set { change } if change.kind == "gpu_switch")
        && !opts.dry_run;
    let refresh = matches!(&request.action, Action::Set{change} if change.kind=="display_refresh_rate")
        && !opts.dry_run
        && !crate::ipc::session();
    let mut first = request.clone();
    if firmware || graphics || refresh {
        first.dry_run = true;
        first.confirmed = false;
    }
    let mut response = if matches!(cmd, Command::Service { .. }) {
        crate::client::service_call(first, timeout).await
    } else {
        crate::client::call(first, timeout).await
    };
    if opts.verbose {
        eprintln!(
            "{} {} ms",
            text("Request completed in", "请求耗时"),
            start.elapsed().as_millis()
        );
    }
    // A GPU-only profile can return the same preflight as a direct switch.
    let profile_gpu = matches!(request.action, Action::ProfileApply { .. })
        && response.code == 11
        && !opts.dry_run
        && matches!(response.data.as_array().map(Vec::as_slice), Some([row]) if row["kind"] == "gpu_switch");
    let strix = matches!(&request.action,Action::Set{change} if matches!(change.kind.as_str(),"fan_curve"|"pump_mode"))
        && response.code == 11
        && response.data[0]["pwm_points"].is_array()
        && !opts.dry_run;
    let needs_confirmation = if strix {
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
        if !((gpu_change || refresh || strix) && opts.yes && !bios_gpu)
            && (opts.json || !confirm(&response))
        {
            response.success = false;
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
        } else if graphics && !bios_gpu {
            crate::client::call(request, timeout).await
        } else {
            crate::client::service_call(request, timeout).await
        };
    }
    response
}

async fn execute(cmd: &Command, opts: &Options) -> Result<Value, Failure> {
    match cmd {
        Command::Completions { shell } => {
            return Ok(envelope(
                json!({"script": completions::script(shell)}),
                0,
                "",
            ));
        }
        Command::Service {
            action: Some(action @ (Service::Start | Service::Stop | Service::Restart)),
        } => {
            let message = service::manage(action, opts).await?;
            return Ok(envelope(json!({"dry_run":opts.dry_run}), 0, &message));
        }
        _ => {}
    }
    let request = request::build(cmd, opts)?;
    let query = matches!(request.action, Action::Status | Action::Probe);
    let direct_gpu =
        matches!(&request.action, Action::Set { change } if change.kind == "gpu_switch");
    let reply = exchange(request, cmd, opts).await;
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
        return Ok(result);
    }
    let mut body = if query && reply.success {
        let snapshot = reply
            .snapshot
            .ok_or_else(|| Failure::new(12, "Missing state in response"))?;
        views::select(cmd, snapshot, opts.device.as_deref())?
    } else {
        let mut body = json!({"data": reply.data});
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
    if gpu_change && (opts.dry_run || matches!(reply.code, 7 | 11)) {
        body["warning"] = json!(output::GPU_WARNING);
    }
    let mut result = envelope(body, reply.code, &reply.message);
    if reply.success && !opts.dry_run {
        export::save(cmd, &mut result)?;
    }
    Ok(result)
}

fn emit(result: &Value, as_json: bool, quiet: bool) -> io::Result<()> {
    if as_json {
        writeln!(io::stdout().lock(), "{result}")
    } else if result["success"] == false {
        output::human(&mut io::stderr().lock(), result, quiet)
    } else {
        output::human(&mut io::stdout().lock(), result, quiet)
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
        let result = tokio::select! {
            _ = &mut cancelled, if sampling.is_some() => return 0,
            sample = next_sample => sample.unwrap_or_else(|err| envelope(json!({}), err.code, &err.message)),
        };
        let code = result["code"].as_u64().unwrap_or(1) as u8;
        if let Err(e) = emit(&result, opts.json, opts.quiet) {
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
        Err(error) if zh => (
            2,
            format!("{prefix}{error}\n\n运行 'owls --help' 查看用法。\n"),
        ),
        Err(error) => (
            2,
            format!("{prefix} {error}\n\nRun 'owls --help' for usage.\n"),
        ),
    };
    if json {
        let _ = emit(&envelope(json!({}), code, &message), true, false);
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
