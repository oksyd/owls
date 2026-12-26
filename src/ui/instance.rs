//! A second desktop launch should reveal the existing panel, including any
//! unsaved draft. The only cross-process message here is "show the panel".
use super::{App, updates};
use std::rc::Rc;
use tokio::sync::mpsc;

enum Event {
    Activate,
    #[cfg(target_os = "linux")]
    Host(bool),
}

pub(super) struct Instance {
    pub has_tray: bool,
    events: mpsc::Receiver<Event>,
    #[cfg(target_os = "linux")]
    _connection: Option<zbus::Connection>,
}

impl Instance {
    pub fn listen(self, app: &Rc<App>) -> Result<(), slint::EventLoopError> {
        let weak = Rc::downgrade(app);
        slint::spawn_local(async move {
            let mut instance = self;
            while let Some(event) = instance.events.recv().await {
                let Some(app) = weak.upgrade() else { break };
                let Some(ui) = app.ui.upgrade() else { break };
                let result = match event {
                    Event::Activate => app.show_panel(true),
                    #[cfg(target_os = "linux")]
                    Event::Host(available) => app.set_tray_host(&ui, available),
                };
                if let Err(error) = result {
                    ui.set_error(error.to_string().into());
                }
            }
        })?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod bus {
    use super::*;
    use futures_lite::StreamExt;
    use tokio::time::{Duration, timeout};
    use zbus::fdo::{DBusProxy, RequestNameFlags};

    const PATH: &str = "/org/owls/Tray1";
    const WATCHER: &str = "org.kde.StatusNotifierWatcher";
    const WATCHER_PATH: &str = "/StatusNotifierWatcher";
    struct Panel(mpsc::Sender<Event>);

    #[zbus::interface(name = "org.owls.Tray1")]
    impl Panel {
        fn activate(&self) {
            let _ = self.0.try_send(Event::Activate);
        }
    }

    pub(super) async fn connect(tx: mpsc::Sender<Event>) -> Result<zbus::Connection, zbus::Error> {
        zbus::connection::Builder::session()?
            .serve_at(PATH, Panel(tx))?
            .build()
            .await
    }

    pub(super) async fn claim(bus: &zbus::Connection) -> Result<bool, zbus::Error> {
        let name = if crate::ipc::session() {
            "org.owls.Simulation1"
        } else {
            "org.owls.Tray1"
        };
        // Queue an update child behind its parent. If startup fails, dropping
        // the child leaves the original registration undisturbed.
        let flags = if updates::replacement() {
            RequestNameFlags::AllowReplacement
        } else {
            RequestNameFlags::DoNotQueue
        };
        match bus.request_name_with_flags(name, flags.into()).await {
            Err(zbus::Error::NameTaken) => {
                bus.call_method(Some(name), PATH, Some("org.owls.Tray1"), "Activate", &())
                    .await?;
                Ok(false)
            }
            Err(error) => Err(error),
            Ok(_) => Ok(true),
        }
    }

    async fn host_registered(bus: &zbus::Connection) -> zbus::Result<bool> {
        // A watcher may be running without a panel to display its icons.
        // Query its current owner without starting a service on the user's bus.
        let owner = DBusProxy::new(bus)
            .await?
            .get_name_owner(WATCHER.try_into()?)
            .await?;
        zbus::Proxy::new(bus, owner.as_str(), WATCHER_PATH, WATCHER)
            .await?
            .get_property("IsStatusNotifierHostRegistered")
            .await
    }

    pub(super) async fn available(bus: &zbus::Connection) -> bool {
        matches!(
            timeout(Duration::from_millis(500), host_registered(bus)).await,
            Ok(Ok(true))
        )
    }

    // The desktop panel and its watcher can start in either order. Subscribe
    // first, then sample again to close the gap since the startup probe.
    pub(super) async fn watch(
        bus: zbus::Connection,
        tx: mpsc::Sender<Event>,
        mut previous: bool,
    ) -> zbus::Result<()> {
        let watcher = zbus::Proxy::new(&bus, WATCHER, WATCHER_PATH, WATCHER).await?;
        let mut owners = watcher.receive_owner_changed().await?;
        let mut added = watcher
            .receive_signal("StatusNotifierHostRegistered")
            .await?;
        let mut removed = watcher
            .receive_signal("StatusNotifierHostUnregistered")
            .await?;
        loop {
            let present = available(&bus).await;
            if present != previous {
                if tx.send(Event::Host(present)).await.is_err() {
                    break;
                }
                previous = present;
            }
            tokio::select! {
                Some(_) = owners.next() => {}
                Some(_) = added.next() => {}
                Some(_) = removed.next() => {}
                _ = tx.closed() => break,
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub(super) async fn acquire() -> Result<Option<Instance>, Box<dyn std::error::Error>> {
    use tokio::time::{Duration, timeout};
    let (tx, events) = mpsc::channel(4);
    let Ok(Ok(bus)) = timeout(Duration::from_millis(700), bus::connect(tx.clone())).await else {
        // The standalone panel also works on desktops without a session bus.
        return Ok(Some(Instance {
            has_tray: false,
            events,
            _connection: None,
        }));
    };
    // Once connected, a slow existing owner must not spawn a duplicate panel.
    if !timeout(Duration::from_secs(2), bus::claim(&bus)).await?? {
        return Ok(None);
    }
    // A missing or unresponsive tray must not prevent a standalone launch.
    let has_tray = bus::available(&bus).await;
    let connection = bus.clone();
    tokio::spawn(async move {
        if let Err(error) = bus::watch(connection, tx, has_tray).await {
            tracing::debug!(%error, "Cannot monitor tray host changes");
        }
    });
    Ok(Some(Instance {
        has_tray,
        events,
        _connection: Some(bus),
    }))
}

#[cfg(windows)]
pub(super) async fn acquire() -> Result<Option<Instance>, Box<dyn std::error::Error>> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::{
        Win32::{
            Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0},
            System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject},
        },
        core::HSTRING,
    };
    // An explicit UAC relaunch creates the elevated UI before the old one
    // exits. Keep this handoff separate from simulation and normal launches.
    let scope = if crate::ipc::session() {
        "Simulation"
    } else if crate::hal::win32::elevated()? {
        "Elevated"
    } else {
        "Desktop"
    };
    let name = HSTRING::from(format!(r"Local\Owls.Tray.{scope}"));
    // SAFETY: a named, auto-reset event has no payload or inherited handles.
    // Capture last-error before any other call and transfer ownership once.
    let (event, existing) = unsafe {
        let handle = CreateEventW(None, false, false, &name)?;
        let existing = GetLastError() == ERROR_ALREADY_EXISTS;
        (OwnedHandle::from_raw_handle(handle.0), existing)
    };
    if existing && !updates::replacement() {
        // SAFETY: the event remains owned until SetEvent returns.
        unsafe {
            SetEvent(HANDLE(event.as_raw_handle()))?;
        }
        return Ok(None);
    }
    let (tx, events) = mpsc::channel(1);
    std::thread::Builder::new()
        .name("owls-activate".into())
        .spawn(move || {
            // SAFETY: this thread holds the event handle for the UI process lifetime.
            while unsafe { WaitForSingleObject(HANDLE(event.as_raw_handle()), INFINITE) }
                == WAIT_OBJECT_0
            {
                if tx.is_closed() {
                    break;
                }
                let _ = tx.try_send(Event::Activate);
            }
        })?;
    Ok(Some(Instance {
        has_tray: true,
        events,
    }))
}
