use std::{process::Stdio, time::Duration};

use crate::core::Failure;
use tokio::process::Command;

use crate::cli::args::{Options, Service};

#[cfg(not(windows))]
async fn control(verb: &str) -> Result<(), Failure> {
    let result = Command::new("/usr/bin/systemctl")
        .args(["--no-ask-password", verb, "owlsd.service"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| Failure::new(5, format!("Cannot run systemctl: {e}")))?;
    if result.status.success() {
        return Ok(());
    }
    let reason = String::from_utf8_lossy(&result.stderr);
    let code = if reason.contains("denied") || reason.contains("authentication") {
        4
    } else {
        5
    };
    Err(Failure::new(
        code,
        format!("Cannot {verb} the Owls service: {}", reason.trim()),
    ))
}

#[cfg(windows)]
async fn control(verb: &str) -> Result<(), Failure> {
    let system =
        std::env::var_os("SystemRoot").ok_or_else(|| Failure::new(5, "Missing SystemRoot"))?;
    let sc = std::path::PathBuf::from(system)
        .join("System32")
        .join("sc.exe");
    let restart = verb == "restart";
    let mut current = if restart { "stop" } else { verb };
    loop {
        let result = Command::new(&sc)
            .args([current, "Owls Service"])
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|e| Failure::new(5, format!("Cannot run service controller: {e}")))?;
        match (current, result.status.code()) {
            ("stop", Some(0 | 1062)) if restart => current = "start",
            // The service controller can acknowledge STOP before the service exits.
            ("start", Some(1056 | 1061)) if restart => {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            (_, Some(0)) => return Ok(()),
            (_, Some(5)) => return Err(Failure::new(4, "Access denied by service manager")),
            _ => {
                return Err(Failure::new(
                    5,
                    format!("Cannot {current} Owls Service ({})", result.status),
                ));
            }
        }
    }
}

pub async fn manage(service: &Service, opts: &Options) -> Result<String, Failure> {
    let verb = match service {
        Service::Start => "start",
        Service::Stop => "stop",
        Service::Restart => "restart",
        Service::Status => return Err(Failure::new(2, "Expected a lifecycle command")),
    };
    if opts.device.is_some() {
        return Err(Failure::new(2, "A service command cannot target a device"));
    }
    if opts.dry_run {
        return Ok(format!("Would {verb} the Owls system service"));
    }
    if std::env::var_os("OWLS_SESSION").is_some() {
        return Err(Failure::new(
            3,
            "System service management disabled in session mode",
        ));
    }
    tokio::time::timeout(Duration::from_secs(opts.timeout), control(verb))
        .await
        .map_err(|_| Failure::new(9, "Service manager timed out. Check service status"))??;
    Ok(format!("Service manager accepted the {verb} request"))
}
