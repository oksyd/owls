//! org.gnome.Mutter.DisplayConfig owns confirmation and rollback, even when
//! the client exits. Never send a temporary configuration without a guard.
use super::*;
use rustix::process::{getegid, geteuid, getgid, getuid};
use std::collections::HashMap;
use zbus::{
    Connection, Proxy,
    fdo::{DBusProxy, RequestNameFlags, RequestNameReply},
    zvariant::{OwnedValue, Value},
};

pub(super) const CONTROLLER: &str = "GNOME";
pub(super) const SOURCE: &str = "org.gnome.Mutter.DisplayConfig";
pub(super) const CONFIRM: &str =
    "GNOME will restore the previous mode unless you confirm in the desktop countdown";
pub(super) const PERSISTENCE: &str = "user";
const PATH: &str = "/org/gnome/Mutter/DisplayConfig";
const SHELL: &str = "org.gnome.Shell";
const VERIFY: u32 = 0;
const PERSISTENT: u32 = 2;

type Props = HashMap<String, OwnedValue>;
type MonitorId = (String, String, String, String);
type Mode = (String, i32, i32, f64, f64, Vec<f64>, Props);
type Monitor = (MonitorId, Vec<Mode>, Props);
type Logical = (i32, i32, f64, u32, bool, Vec<MonitorId>, Props);
type State = (u32, Vec<Monitor>, Vec<Logical>, Props);

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Binding {
    bus: String,
    owner: String,
    serial: u32,
    // Includes the EDID serial. Never expose the monitor tuple to the client.
    monitor: MonitorId,
    width: i32,
    height: i32,
    scale: u64,
    layout: Option<u32>,
    modes: Vec<(u32, String)>,
}

pub(super) fn eligible() -> bool {
    !geteuid().is_root()
        && getuid() == geteuid()
        && getgid() == getegid()
        && std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland")
        && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|n| !n.is_empty())
        && std::env::var("XDG_CURRENT_DESKTOP")
            .is_ok_and(|v| v.split(':').any(|s| s.eq_ignore_ascii_case("GNOME")))
        && std::env::var("DBUS_SESSION_BUS_ADDRESS")
            .is_ok_and(|v| v.starts_with("unix:") && !v.contains(';'))
}

fn bool_prop(props: &Props, key: &str) -> Option<bool> {
    props
        .get(key)
        .map_or(Some(false), |v| bool::try_from(v).ok())
}
fn number(props: &Props, key: &str, default: u32) -> Option<u32> {
    props
        .get(key)
        .map_or(Some(default), |v| u32::try_from(v).ok())
}
fn fixed(props: &Props) -> bool {
    props
        .get("refresh-rate-mode")
        .is_none_or(|v| <&str>::try_from(v) == Ok("fixed"))
        && bool_prop(props, "is-interlaced") == Some(false)
}

fn parse(
    (serial, monitors, logical, global): State,
    owner: String,
    allowed: bool,
) -> Option<Panel> {
    let mut panels = monitors
        .iter()
        .filter(|m| bool_prop(&m.2, "is-builtin") == Some(true));
    let (monitor, modes, props) = panels.next()?;
    if panels.next().is_some()
        || modes.len() > 512
        || monitor.0.is_empty()
        || monitor.0.len() > 64
        || !monitor
            .0
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return None;
    }
    let mut current = modes
        .iter()
        .filter(|m| bool_prop(&m.6, "is-current") == Some(true));
    let active = current.next()?;
    if current.next().is_some()
        || active.1 <= 0
        || active.2 <= 0
        || !(24.0..=1000.0).contains(&active.3)
    {
        return None;
    }
    let (_, width, height, hz, _, _, _) = active;
    let layout = number(&global, "layout-mode", 1)?;
    let change_layout = bool_prop(&global, "supports-changing-layout-mode")?;
    let mut writable = allowed
        && monitors.len() == 1
        && logical.len() == 1
        && fixed(&active.6)
        && (layout == 1 || (layout == 2 && change_layout))
        && !bool_prop(props, "is-for-lease")?
        && !bool_prop(props, "is-underscanning")?
        && number(props, "color-mode", 0)? == 0
        && number(props, "rgb-range", 1)? == 1;
    let (x, y, scale, transform, primary, outputs, _) =
        logical.iter().find(|m| m.5.contains(monitor))?;
    writable &= *x == 0
        && *y == 0
        && *transform == 0
        && *primary
        && outputs.len() == 1
        && scale.is_finite()
        && *scale > 0.0;
    let mut compatible = Vec::new();
    for (id, w, h, rate, _, scales, properties) in modes {
        if w == width
            && h == height
            && (24.0..=1000.0).contains(rate)
            && fixed(properties)
            && scales.contains(scale)
            && !id.is_empty()
            && id.len() <= 128
            && !id.contains(char::is_control)
        {
            compatible.push((rate.round() as u32, id.clone()));
        }
    }
    compatible.sort_unstable();
    // A nominal Hz choice must map to exactly one mode ID at this resolution.
    let current = hz.round() as u32;
    let rates: Vec<_> = compatible
        .iter()
        .filter_map(|(hz, id)| {
            (compatible
                .iter()
                .filter(|(rate, mode)| rate == hz || mode == id)
                .count()
                == 1)
                .then_some(*hz)
        })
        .collect();
    writable &= rates.contains(&current)
        && compatible
            .iter()
            .any(|(hz, id)| *hz == current && *id == active.0);
    Some(Panel {
        name: format!("{} {}×{}", monitor.0, width, height),
        current,
        millihz: (hz * 1000.0).round() as u32,
        rates,
        writable,
        binding: Binding {
            bus: String::new(),
            owner,
            serial,
            monitor: monitor.clone(),
            width: *width,
            height: *height,
            scale: scale.to_bits(),
            layout: change_layout.then_some(layout),
            modes: compatible,
        },
    })
}

async fn load(connection: &Connection) -> Option<Panel> {
    let bus = DBusProxy::new(connection).await.ok()?;
    let owner = bus.get_name_owner(SOURCE.try_into().ok()?).await.ok()?;
    let name = owner.as_str();
    if bus
        .get_connection_unix_user(name.try_into().ok()?)
        .await
        .ok()?
        != geteuid().as_raw()
    {
        return None;
    }
    let proxy = Proxy::new(connection, name, PATH, SOURCE).await.ok()?;
    let state: State = proxy.call("GetCurrentState", &()).await.ok()?;
    let shell = async {
        let shell = bus.get_name_owner(SHELL.try_into().ok()?).await.ok()?;
        let pid = bus
            .get_connection_unix_process_id(name.try_into().ok()?)
            .await
            .ok()?;
        let shell_pid = bus
            .get_connection_unix_process_id(shell.as_str().try_into().ok()?)
            .await
            .ok()?;
        (pid != 0 && pid == shell_pid).then_some(())
    }
    .await;
    let allowed = shell.is_some()
        && proxy
            .get_property::<bool>("ApplyMonitorsConfigAllowed")
            .await
            .unwrap_or(false);
    let mut panel = parse(state, owner.to_string(), allowed)?;
    panel.binding.bus = connection.server_guid().to_string();
    Some(panel)
}

pub(super) async fn probe() -> Option<Panel> {
    load(&Connection::session().await.ok()?).await
}

async fn request(
    conn: &Connection,
    binding: &Binding,
    hz: u32,
    method: u32,
) -> Result<(), Failure> {
    let rejected = || {
        Failure::new(
            6,
            "GNOME rejected the refresh rate or the display configuration changed",
        )
    };
    let proxy = Proxy::new(conn, binding.owner.as_str(), PATH, SOURCE)
        .await
        .map_err(|_| rejected())?;
    let (_, mode) = binding
        .modes
        .iter()
        .find(|(rate, _)| *rate == hz)
        .ok_or_else(rejected)?;
    let output = (&binding.monitor.0, mode, HashMap::<&str, Value<'_>>::new());
    let logical = (
        0i32,
        0i32,
        f64::from_bits(binding.scale),
        0u32,
        true,
        vec![output],
    );
    let mut properties = HashMap::new();
    if let Some(layout) = binding.layout {
        properties.insert("layout-mode", Value::U32(layout));
    }
    proxy
        .call(
            "ApplyMonitorsConfig",
            &(binding.serial, method, vec![logical], properties),
        )
        .await
        .map_err(|_| rejected())
}

async fn apply_on(
    conn: &Connection,
    panel: &Panel,
    hz: u32,
    preview: bool,
    confirmation: Duration,
) -> Result<Panel, Failure> {
    if !panel.writable || !panel.rates.contains(&hz) || load(conn).await.as_ref() != Some(panel) {
        return Err(Failure::new(6, CHANGED));
    }
    request(conn, &panel.binding, hz, VERIFY).await?;
    if preview {
        return Ok(panel.clone());
    }
    // Keep a non-queued session lock for the entire confirmation. A second
    // persistent request to Mutter would cancel its previous rollback timer.
    let lock = conn
        .request_name_with_flags(
            "org.owls.DisplayConfirmation",
            RequestNameFlags::DoNotQueue.into(),
        )
        .await;
    if !matches!(lock, Ok(RequestNameReply::PrimaryOwner))
        || load(conn).await.as_ref() != Some(panel)
    {
        return Err(Failure::new(6, CHANGED));
    }
    request(conn, &panel.binding, hz, PERSISTENT).await?;
    // The DisplayConfig interface has no "accepted" signal. Wait past Mutter's
    // 20 s confirmation deadline instead of reporting the provisional rate.
    tokio::time::sleep(confirmation).await;
    let Some(active) = load(conn).await else {
        return Err(Failure::new(12, UNVERIFIED));
    };
    let mut expected = panel.binding.clone();
    expected.serial = active.binding.serial;
    if !active.writable || active.binding != expected || active.rates != panel.rates {
        return Err(Failure::new(6, CHANGED));
    }
    if active.current == hz {
        Ok(active)
    } else if active.current == panel.current {
        Err(Failure::new(6, RESTORED))
    } else {
        Err(Failure::new(12, UNVERIFIED))
    }
}

pub(super) async fn apply(panel: &Panel, hz: u32, preview: bool) -> Result<Panel, Failure> {
    let task = async {
        let connection = Connection::session()
            .await
            .map_err(|_| Failure::new(3, UNSUPPORTED))?;
        apply_on(&connection, panel, hz, preview, Duration::from_secs(23)).await
    };
    tokio::time::timeout(Duration::from_secs(if preview { 4 } else { 31 }), task)
        .await
        .map_err(|_| Failure::new(9, UNVERIFIED))?
}

#[cfg(test)]
#[path = "mutter_tests.rs"]
mod tests;
