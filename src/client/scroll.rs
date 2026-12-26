//! This is a user preference of the active KWin compositor. Never proxy the
//! user's bus, device identifier or settings through the privileged service.
use super::*;
use crate::core::{Capability, Failure, Snapshot, Status, safety};
use crate::hal::linux::{Linux, lenovo::scroll::Stick};
use rustix::process::{getegid, geteuid, getgid, getuid};
use serde_json::json;
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, LazyLock};
use zbus::{
    Connection, Proxy,
    fdo::DBusProxy,
    zvariant::{OwnedValue, Value},
};

const NAME: &str = "org.kde.KWin";
const INTERFACE: &str = "org.kde.KWin.InputDevice";
const PATH: &str = "/org/kde/KWin/InputDevice";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const KIND: &str = "trackpoint_scroll";
const REQUIRED: &str = "Middle-button scrolling requires an active KWin Wayland user session and a verified built-in ThinkPad TrackPoint";
const CHANGED: &str = "TrackPoint or KWin configuration changed. Preview again";
const CONFLICT: &str =
    "Check the middle button, scroll lock and other scrolling methods in KDE settings";
const UNVERIFIED: &str = "KWin did not confirm the new TrackPoint scrolling setting";

pub(super) fn eligible() -> bool {
    !ipc::session()
        && !geteuid().is_root()
        && getuid() == geteuid()
        && getgid() == getegid()
        && std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland")
        && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|n| !n.is_empty())
        && std::env::var("XDG_CURRENT_DESKTOP")
            .is_ok_and(|v| v.split(':').any(|name| name.eq_ignore_ascii_case("KDE")))
        && std::env::var("DBUS_SESSION_BUS_ADDRESS")
            .is_ok_and(|v| v.starts_with("unix:") && !v.contains(';'))
}

fn target(s: &Snapshot) -> Option<&Capability> {
    if s.simulated || s.capabilities.iter().any(|c| c.kind == KIND) {
        return None;
    }
    let mut sticks = s.capabilities.iter().filter(|c| c.kind == "trackpoint");
    let cap = sticks.next()?;
    (sticks.next().is_none()
        && cap.source == "sysfs"
        && cap.device == "trackpoint"
        && cap.verified
        && cap.readable
        && cap.current == true
        && matches!(cap.status, Status::Available | Status::ReadOnly))
    .then_some(cap)
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Setting {
    owner: String,
    bus_id: String,
    stick: Stick,
    current: bool,
    conflict: bool,
}

impl Setting {
    fn decode(
        owner: String,
        bus_id: String,
        stick: Stick,
        props: &HashMap<String, OwnedValue>,
    ) -> Option<Self> {
        let flag = |key: &str| bool::try_from(props.get(key)?).ok();
        let number = |key: &str| u32::try_from(props.get(key)?).ok();
        if <&str>::try_from(props.get("sysName")?).ok()? != stick.event
            || <&str>::try_from(props.get("name")?).ok()? != stick.name
            || number("vendor")? != stick.vendor || number("product")? != stick.product
            || !flag("pointer")? || flag("touchpad")? || !flag("enabled")?
            || !flag("supportsScrollOnButtonDown")?
            // KWin reports Qt::MiddleButton in supportedButtons but takes the
            // kernel's BTN_MIDDLE code for scrollButton.
            || i32::try_from(props.get("supportedButtons")?).ok()? & 4 == 0
        {
            return None;
        }
        let middle = number("scrollButton")? == 0x112;
        let active = flag("scrollOnButtonDown")?;
        let conflict =
            !middle || flag("scrollButtonLock")? || flag("scrollEdge")? || flag("scrollTwoFinger")?;
        Some(Self {
            owner,
            bus_id,
            stick,
            current: middle && active,
            conflict,
        })
    }

    fn attach(&self, state: &mut Snapshot) -> bool {
        let Some(cap) = target(state) else {
            return false;
        };
        if cap.controller != self.stick.driver
            || cap.id != format!("lenovo.trackpoint.{}", self.stick.inhibited_ino)
        {
            return false;
        }
        state.capabilities.push(Capability {
            id: "kwin.trackpoint_scroll".into(),
            kind: KIND.into(),
            device: "trackpoint".into(),
            controller: "KWin".into(),
            source: INTERFACE.into(),
            current: json!(self.current),
            status: if self.conflict {
                Status::Conflict
            } else {
                Status::Available
            },
            condition: if self.conflict {
                CONFLICT
            } else {
                "KWin saves this preference in the current user's KDE settings"
            }
            .into(),
            persistence: "user".into(),
            readable: true,
            verified: !self.conflict,
            writable: !self.conflict,
            updated_at: state.timestamp,
            ..Default::default()
        });
        true
    }

    fn revision(&self, desired: bool) -> u64 {
        // This revision lives only for the client's preview and confirmation.
        static KEYS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
        KEYS.hash_one((self, desired))
    }
}

struct KWin {
    bus: Connection,
    kernel: Arc<Linux>,
}

impl KWin {
    async fn connect() -> zbus::Result<Self> {
        Ok(Self {
            bus: Connection::session().await?,
            kernel: Arc::new(Linux::default()),
        })
    }

    async fn device(&self, owner: &str, stick: &Stick) -> zbus::Result<Proxy<'_>> {
        // The name is pinned to the unique owner and the path is derived from
        // the verified sysfs event number, never from a client-supplied value.
        Proxy::new(
            &self.bus,
            owner.to_owned(),
            format!("{PATH}/{}", stick.event),
            PROPERTIES,
        )
        .await
    }

    async fn read(&self) -> Option<Setting> {
        let linux = Arc::clone(&self.kernel);
        let stick = tokio::task::spawn_blocking(move || linux.scroll_stick())
            .await
            .ok()??;
        let bus = DBusProxy::new(&self.bus).await.ok()?;
        let owner = bus.get_name_owner(NAME.try_into().ok()?).await.ok()?;
        if bus
            .get_connection_unix_user(owner.as_str().try_into().ok()?)
            .await
            .ok()?
            != geteuid().as_raw()
        {
            return None;
        }
        // Explicit GetAll bypasses zbus's lazy property cache on every read.
        let proxy = self.device(owner.as_str(), &stick).await.ok()?;
        let properties = proxy.call("GetAll", &(INTERFACE,)).await.ok()?;
        Setting::decode(
            owner.to_string(),
            self.bus.server_guid().to_string(),
            stick,
            &properties,
        )
    }

    async fn set(&self, setting: &Setting, value: bool) -> Result<(), Failure> {
        let device = self
            .device(&setting.owner, &setting.stick)
            .await
            .map_err(|_| Failure::new(6, CHANGED))?;
        device
            .call(
                "Set",
                &(INTERFACE, "scrollOnButtonDown", Value::Bool(value)),
            )
            .await
            .map_err(|_| Failure::new(8, "KWin rejected the TrackPoint preference"))
    }
}

pub(super) async fn append(state: &mut Snapshot, time: Duration) {
    if target(state).is_none() {
        return;
    }
    let read = async { KWin::connect().await.ok()?.read().await };
    match tokio::time::timeout(time.min(Duration::from_millis(180)), read).await {
        Ok(Some(setting)) => {
            setting.attach(state);
        }
        Ok(None) => (),
        Err(_) => state.deferred.push(KIND),
    }
}

async fn execute(
    desktop: &KWin,
    request: &Request,
    mut state: Snapshot,
) -> Result<Response, Failure> {
    let Action::Set { change } = &request.action else {
        return Err(Failure::new(2, "Invalid session request"));
    };
    if change.kind != KIND || target(&state).is_none() {
        return Err(Failure::new(3, REQUIRED));
    }
    let mut setting = desktop
        .read()
        .await
        .ok_or_else(|| Failure::new(3, REQUIRED))?;
    if !setting.attach(&mut state) {
        return Err(Failure::new(6, CHANGED));
    }
    if setting.conflict {
        return Err(Failure::new(6, CONFLICT));
    }
    let op = safety::prepare(&state, change)?;
    let crate::core::control::Control::TrackpointScroll(desired) = op.control else {
        return Err(Failure::new(2, "Expected a boolean"));
    };
    let previous = setting.current;
    let revision = setting.revision(desired);
    if request.expected_revision.is_some_and(|key| key != revision) {
        return Err(Failure::new(6, CHANGED));
    }
    let (status, message) = if request.dry_run {
        state.revision = revision;
        ("preview", "Preview only")
    } else if desired == previous {
        ("unchanged", "Unchanged")
    } else {
        if desktop.read().await.as_ref() != Some(&setting) {
            return Err(Failure::new(6, CHANGED));
        }
        desktop.set(&setting, desired).await?;
        setting.current = desired;
        if desktop.read().await.as_ref() != Some(&setting) {
            return Err(Failure::new(12, UNVERIFIED));
        }
        let cap = state
            .capabilities
            .iter_mut()
            .find(|cap| cap.kind == KIND)
            .ok_or_else(|| Failure::new(12, UNVERIFIED))?;
        cap.current = json!(desired);
        ("verified", "Verified")
    };
    let mut reply = Response::new(0, message);
    reply.data = json!([{"kind": KIND, "device": "trackpoint", "previous": previous,
        "desired": desired, "actual": setting.current, "status": status}]);
    reply.snapshot = Some(state);
    Ok(reply)
}

pub(super) async fn change(request: &Request, timeout: Duration) -> Response {
    if !eligible() {
        return Response::new(3, REQUIRED);
    }
    let task = async {
        // Only request a read-only snapshot. The originating Set is never sent
        // to the service, even when no desktop or compositor is available.
        let mut reply = machine(&Request::new(Action::Status), timeout).await;
        if !reply.success {
            return reply;
        }
        let Some(state) = reply.snapshot.take().filter(|s| target(s).is_some()) else {
            return Response::new(3, REQUIRED);
        };
        let Ok(kwin) = KWin::connect().await else {
            return Response::new(3, REQUIRED);
        };
        execute(&kwin, request, state)
            .await
            .unwrap_or_else(|e| Response::new(e.code, e.message))
    };
    tokio::time::timeout(timeout, task)
        .await
        .unwrap_or_else(|_| {
            Response::new(
                9,
                "KWin request timed out. Check the setting before retrying",
            )
        })
}

#[cfg(test)]
mod tests;
