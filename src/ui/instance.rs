//! A second desktop launch should reveal the existing panel, including any
//! unsaved draft. The only cross-process message here is "show the panel".
use super::{App, updates};
use slint::{ComponentHandle, winit_030::WinitWindowAccessor};
use std::rc::Rc;
use tokio::sync::mpsc;

pub(super) struct Instance {
    pub has_tray: bool,
    activations: mpsc::Receiver<()>,
    #[cfg(target_os = "linux")]
    _connection: Option<zbus::Connection>,
}

impl Instance {
    pub fn listen(self, app: &Rc<App>) -> Result<(), slint::EventLoopError> {
        let weak = Rc::downgrade(app);
        slint::spawn_local(async move {
            let mut instance = self;
            while instance.activations.recv().await.is_some() {
                let Some(app) = weak.upgrade() else { break };
                let Some(ui) = app.ui.upgrade() else { break };
                if !app.panel_visible() {
                    if let Err(error) = app.show_panel(true) {
                        ui.set_error(error.to_string().into());
                    }
                } else {
                    ui.window().set_minimized(false);
                    ui.window()
                        .with_winit_window(|native| native.focus_window());
                }
            }
        })?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod bus {
    use super::*;
    use zbus::fdo::{DBusProxy, RequestNameFlags};

    const PATH: &str = "/org/owls/Tray1";
    struct Panel(mpsc::Sender<()>);

    #[zbus::interface(name = "org.owls.Tray1")]
    impl Panel {
        fn activate(&self) {
            let _ = self.0.try_send(());
        }
    }

    pub(super) async fn connect(tx: mpsc::Sender<()>) -> Result<zbus::Connection, zbus::Error> {
        zbus::connection::Builder::session()?
            .serve_at(PATH, Panel(tx))?
            .build()
            .await
    }

    pub(super) async fn acquire(
        bus: zbus::Connection,
        activations: mpsc::Receiver<()>,
    ) -> Result<Option<Instance>, zbus::Error> {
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
                return Ok(None);
            }
            Err(error) => return Err(error),
            Ok(_) => (),
        }
        let has_tray = DBusProxy::new(&bus)
            .await?
            .name_has_owner("org.kde.StatusNotifierWatcher".try_into()?)
            .await
            .unwrap_or(false);
        Ok(Some(Instance {
            has_tray,
            activations,
            _connection: Some(bus),
        }))
    }
}

#[cfg(target_os = "linux")]
pub(super) async fn acquire() -> Result<Option<Instance>, Box<dyn std::error::Error>> {
    use tokio::time::{Duration, timeout};
    let (tx, activations) = mpsc::channel(1);
    let Ok(Ok(bus)) = timeout(Duration::from_millis(700), bus::connect(tx)).await else {
        // The standalone panel also works on desktops without a session bus.
        return Ok(Some(Instance {
            has_tray: false,
            activations,
            _connection: None,
        }));
    };
    // Once connected, a slow existing owner must not spawn a duplicate panel.
    Ok(timeout(Duration::from_secs(2), bus::acquire(bus, activations)).await??)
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
    let (tx, activations) = mpsc::channel(1);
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
                let _ = tx.try_send(());
            }
        })?;
    Ok(Some(Instance {
        has_tray: true,
        activations,
    }))
}
