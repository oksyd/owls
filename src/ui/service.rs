//! User-initiated recovery for the packaged Linux service. A status request,
//! device selection or hardware edit never starts the service.
use super::{Action, App, Flyout, Request};
use std::rc::Rc;

pub(super) fn uses_system_bus() -> bool {
    cfg!(target_os = "linux") && !crate::ipc::session()
}

pub(super) fn bind(app: &Rc<App>, ui: &Flyout) {
    ui.set_can_start_service(uses_system_bus());
    let app = app.clone();
    ui.on_start_service(move || {
        let Some(ui) = app.ui.upgrade() else { return };
        if !app.panel_visible()
            || (app.dialog() && !ui.get_offer_draft_start())
            || ui.get_busy()
            || app.updater.replacing.get()
        {
            return;
        }
        #[cfg(target_os = "linux")]
        if ui.get_can_start_service()
            && uses_system_bus()
            && app
                .snapshot
                .borrow()
                .as_ref()
                .is_none_or(|s| !s.simulated && s.service == "local")
        {
            return linux::start(&app, &ui);
        }
        app.send(Request::new(Action::Probe));
    });
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::ui::{Activity, requests::Flight};
    use std::time::Duration;
    use tokio::time::{sleep, timeout};
    use zbus::{
        Connection, Proxy, fdo::DBusProxy, names::BusName, proxy::MethodFlags,
        zvariant::OwnedObjectPath,
    };

    const MANAGER: &str = "org.freedesktop.systemd1";
    const PATH: &str = "/org/freedesktop/systemd1";
    const DAEMON: &str = "org.owls.Daemon1";
    const UNIT: &str = "owlsd.service";

    pub(super) fn start(app: &Rc<App>, ui: &Flyout) {
        if app.flight.get() == Flight::Poll && app.queued.borrow().is_none() {
            app.flight.set(Flight::StartQueued);
            ui.set_activity(Activity::Start);
            return;
        }
        if app.flight.get() != Flight::Idle {
            return;
        }
        app.timer.stop();
        app.feedback.stop();
        app.flight.set(Flight::Writing);
        ui.set_activity(Activity::Start);
        ui.set_service_error("".into());
        ui.set_error("".into());
        ui.set_message("".into());
        let owner = app.clone();
        if let Err(error) = slint::spawn_local(async move {
            let result = owner
                .runtime
                .spawn(async {
                    let job = async {
                        let bus = Connection::system().await.map_err(|_| "service_bus")?;
                        ensure_running(&bus).await
                    };
                    timeout(Duration::from_secs(45), job)
                        .await
                        .unwrap_or(Err("service_timeout"))
                })
                .await
                .unwrap_or(Err("service_failed"));
            owner.flight.set(Flight::Idle);
            let Some(ui) = owner.ui.upgrade() else { return };
            ui.set_activity(Activity::Idle);
            match result {
                Ok(()) => owner.send(Request::new(Action::Probe)),
                Err(reason) => {
                    // Leave a manual rescan available if systemd cannot start
                    // the unit. A denied prompt can be retried immediately.
                    if matches!(reason, "service_bus" | "service_missing" | "service_masked") {
                        ui.set_can_start_service(false);
                    }
                    ui.set_service_error(reason.into());
                    owner.schedule();
                }
            }
        }) {
            app.flight.set(Flight::Idle);
            ui.set_activity(Activity::Idle);
            ui.set_error(error.to_string().into());
            app.schedule();
        }
    }

    fn failure(name: &str) -> &'static str {
        match name {
            "org.freedesktop.systemd1.NoSuchUnit" => "service_missing",
            "org.freedesktop.systemd1.UnitMasked" => "service_masked",
            "org.freedesktop.DBus.Error.AccessDenied"
            | "org.freedesktop.DBus.Error.InteractiveAuthorizationRequired"
            | "org.freedesktop.DBus.Error.AuthFailed" => "service_permission",
            "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner" => "service_bus",
            _ => "service_failed",
        }
    }

    async fn ensure_running(bus: &Connection) -> Result<(), &'static str> {
        let dbus = DBusProxy::new(bus).await.map_err(|_| "service_bus")?;
        let name = BusName::try_from(DAEMON).map_err(|_| "service_bus")?;
        if dbus
            .name_has_owner(name.clone())
            .await
            .map_err(|_| "service_bus")?
        {
            return Ok(());
        }
        let manager = Proxy::new(bus, MANAGER, PATH, "org.freedesktop.systemd1.Manager")
            .await
            .map_err(|_| "service_bus")?;
        // 'fail' leaves conflicting jobs alone. Never enable the unit at boot,
        // replace an existing job, install a package or change its policy.
        let _: OwnedObjectPath = manager
            .call_with_flags(
                "StartUnit",
                MethodFlags::AllowInteractiveAuth.into(),
                &(UNIT, "fail"),
            )
            .await
            .map_err(|err| match err {
                zbus::Error::MethodError(name, _, _) => failure(name.as_str()),
                _ => "service_failed",
            })?
            .ok_or("service_failed")?;
        // StartUnit acknowledges a queued job. The packaged Type=dbus unit
        // becomes usable only once it owns its well-known bus name.
        timeout(Duration::from_secs(16), async {
            while !dbus
                .name_has_owner(name.clone())
                .await
                .map_err(|_| "service_bus")?
            {
                sleep(Duration::from_millis(200)).await;
            }
            Ok(())
        })
        .await
        .unwrap_or(Err("service_timeout"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{
            process::Stdio,
            sync::{
                Arc,
                atomic::{AtomicUsize, Ordering},
            },
        };
        use tokio::{
            io::{AsyncBufReadExt, BufReader},
            process::Command,
        };
        use zbus::{
            connection::Builder,
            message::{Flags, Header},
        };

        struct Manager(Arc<AtomicUsize>);

        #[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
        impl Manager {
            async fn start_unit(
                &self,
                unit: &str,
                mode: &str,
                #[zbus(header)] header: Header<'_>,
                #[zbus(connection)] connection: &Connection,
            ) -> zbus::fdo::Result<OwnedObjectPath> {
                assert_eq!((unit, mode), (UNIT, "fail"));
                assert!(
                    header
                        .primary()
                        .flags()
                        .contains(Flags::AllowInteractiveAuth)
                );
                if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(zbus::fdo::Error::AccessDenied("Canceled".into()));
                }
                connection.request_name(DAEMON).await?;
                Ok(OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/1").unwrap())
            }
        }

        #[tokio::test]
        async fn explicit_start_can_retry_denial_and_never_restarts_a_live_service() {
            // Only a private bus can be used here, even on a systemd machine.
            let directory = tempfile::tempdir().unwrap();
            let conf = directory.path().join("private.conf");
            std::fs::write(
                &conf,
                include_str!("../../tests/integration/session.conf")
                    .replace("org.owls.Simulation1", MANAGER),
            )
            .unwrap();
            let child = Command::new("dbus-daemon")
                .args(["--nofork", "--print-address=1", "--config-file"])
                .arg(&conf)
                .arg(format!(
                    "--address=unix:path={}",
                    directory.path().join("bus").display()
                ))
                .kill_on_drop(true)
                .stdout(Stdio::piped())
                .spawn();
            if child
                .as_ref()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                return;
            }
            let mut bus = child.unwrap();
            let address = BufReader::new(bus.stdout.take().unwrap())
                .lines()
                .next_line()
                .await
                .unwrap()
                .unwrap();
            assert!(address.starts_with("unix:"));
            let calls = Arc::new(AtomicUsize::new(0));
            let _server = Builder::address(address.as_str())
                .unwrap()
                .name(MANAGER)
                .unwrap()
                .serve_at(PATH, Manager(calls.clone()))
                .unwrap()
                .build()
                .await
                .unwrap();
            let client = Builder::address(address.as_str())
                .unwrap()
                .build()
                .await
                .unwrap();
            assert_eq!(ensure_running(&client).await, Err("service_permission"));
            assert_eq!(ensure_running(&client).await, Ok(()));
            assert_eq!(ensure_running(&client).await, Ok(()));
            assert_eq!(calls.load(Ordering::SeqCst), 2);
        }
    }
}
