mod cli;
mod client;
mod config_file;
mod core;
mod daemon;
#[cfg(feature = "desktop")]
mod desktop_policy;
mod hal;
mod i18n;
mod ipc;
mod providers;
#[cfg(feature = "desktop")]
mod ui;

use cli::Command;
// Cargo checks optional dependencies against this binary even when only the
// snapshot example uses them. A dev-dependency would pull Slint into CLI tests.
#[cfg(feature = "snapshot")]
use slint_snapshot as _;
use std::process::ExitCode;

fn main() -> ExitCode {
    #[cfg(windows)]
    if let Some(code) = client::refresh::guard_entry() {
        return code;
    }
    let cli = match cli::parse() {
        Ok(cli) => cli,
        Err(code) => return code,
    };
    // Dispatch before starting a runtime. The desktop event loop owns the main thread.
    match cli.command {
        Some(Command::Daemon(options)) => finish(daemon::start(options)),
        #[cfg(feature = "desktop")]
        Some(Command::Ui) => finish(ui::run(true)),
        #[cfg(feature = "desktop")]
        None if std::env::args_os().len() == 1 && ui::graphical_session() => finish(ui::run(false)),
        _ => ExitCode::from(cli::run(cli)),
    }
}

fn finish(result: Result<(), impl std::fmt::Display>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("owls: {}", i18n::message(&error.to_string()));
            ExitCode::FAILURE
        }
    }
}
