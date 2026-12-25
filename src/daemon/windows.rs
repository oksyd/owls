//! Bridge the Service Control Manager to the same daemon as foreground use.
use std::{ffi::OsString, sync::OnceLock, time::Duration};
use tokio::sync::oneshot;
use windows_service::{
    define_windows_service,
    service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult, ServiceStatusHandle},
    service_dispatcher,
};

const NAME: &str = "Owls Service";
static SCM: OnceLock<ServiceStatusHandle> = OnceLock::new();

define_windows_service!(entry, service_main);

pub fn dispatch() -> Result<(), crate::ipc::Error> {
    service_dispatcher::start(NAME, entry)?;
    Ok(())
}

/// Called by the engine after binding both pipes and probing the provider.
/// In a foreground process there is no SCM registration.
pub fn report_running() -> std::io::Result<()> {
    if let Some(handle) = SCM.get() {
        handle
            .set_service_status(status(ServiceState::Running, ServiceExitCode::NO_ERROR))
            .map_err(std::io::Error::other)?;
    }
    Ok(())
}

fn status(state: ServiceState, exit_code: ServiceExitCode) -> ServiceStatus {
    let pending = matches!(
        state,
        ServiceState::StartPending | ServiceState::StopPending
    );
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: if state == ServiceState::Running {
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
        } else {
            ServiceControlAccept::empty()
        },
        exit_code,
        checkpoint: u32::from(pending),
        wait_hint: if pending {
            Duration::from_secs(10)
        } else {
            Duration::ZERO
        },
        process_id: None,
    }
}

fn service_main(_scm_args: Vec<OsString>) {
    // SCM start parameters must never enable writes or redirect the
    // service's config, IPC endpoint or state directory.
    let (stop, shutdown) = oneshot::channel();
    let mut stop = Some(stop);
    let registered = service_control_handler::register(NAME, move |event| match event {
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        ServiceControl::Stop | ServiceControl::Shutdown => {
            if let Some(handle) = SCM.get() {
                let _ = handle.set_service_status(status(
                    ServiceState::StopPending,
                    ServiceExitCode::Win32(0),
                ));
            }
            if let Some(stop) = stop.take() {
                let _ = stop.send(());
            }
            ServiceControlHandlerResult::NoError
        }
        _ => ServiceControlHandlerResult::NotImplemented,
    });
    let Ok(registered) = registered else { return };
    let _ = SCM.set(registered);
    let start = registered.set_service_status(status(
        ServiceState::StartPending,
        ServiceExitCode::NO_ERROR,
    ));
    let options = super::Options {
        service: true,
        ..Default::default()
    };
    let exit = if start.is_ok() && super::run(options, shutdown).is_ok() {
        ServiceExitCode::Win32(0)
    } else {
        ServiceExitCode::ServiceSpecific(1)
    };
    let _ = registered.set_service_status(status(ServiceState::Stopped, exit));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scm_rejects_command_line_overrides() {
        let parse = |extra: &[&str]| {
            crate::cli::Cli::try_parse_from(["owls", "daemon", "--service"].iter().chain(extra))
        };
        assert!(matches!(
            parse(&[]).unwrap().command,
            Some(crate::cli::Command::Daemon(super::super::Options {
                service: true,
                ..
            }))
        ));
        assert!(parse(&["--allow-writes"]).is_err());
        assert!(parse(&["--config", "other.toml"]).is_err());
        assert!(parse(&["--mock", crate::providers::mock::SCENARIOS[0]]).is_err());
    }

    #[test]
    fn stop_pending_is_bounded_and_does_not_accept_new_controls() {
        let pending = status(ServiceState::StopPending, ServiceExitCode::NO_ERROR);
        assert!(pending.controls_accepted.is_empty());
        assert_eq!(pending.wait_hint, Duration::from_secs(10));
        assert_eq!(pending.checkpoint, 1);
    }
}
