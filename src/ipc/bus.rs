use super::*;
use std::collections::HashMap;
use zbus::{Connection, Proxy, connection::Builder, message::Header, zvariant::Value};

const NAME: &str = "org.owls.Daemon1";
const PATH: &str = "/org/owls/Daemon1";
const INTERFACE: &str = "org.owls.Control1";

pub(super) async fn exchange(raw: &str, _: bool) -> Result<String, Error> {
    let conn = if session() {
        Connection::session().await?
    } else {
        Connection::system().await?
    };
    let proxy = Proxy::new(&conn, NAME, PATH, INTERFACE).await?;
    Ok(proxy.call("Execute", &(raw,)).await?)
}

struct Endpoint {
    queue: mpsc::Sender<Call>,
    session: bool,
}

async fn authorize(conn: &Connection, header: &Header<'_>, action: &str) -> Result<bool, Error> {
    let name = header.sender().ok_or("missing sender")?;
    let bus = zbus::fdo::DBusProxy::new(conn).await?;
    if bus.get_connection_unix_user(name.clone().into()).await? == 0 {
        return Ok(true);
    }
    // Bind the subject to an authenticated unique bus name, never a PID from the request.
    let subject = (
        "system-bus-name",
        HashMap::from([("name", Value::from(name.as_str()))]),
    );
    let policy = Proxy::new(
        conn,
        "org.freedesktop.PolicyKit1",
        "/org/freedesktop/PolicyKit1/Authority",
        "org.freedesktop.PolicyKit1.Authority",
    )
    .await?;
    let result: ((bool, bool, HashMap<String, String>),) = policy
        .call(
            "CheckAuthorization",
            &(subject, action, HashMap::<&str, &str>::new(), 0u32, ""),
        )
        .await?;
    Ok(result.0.0)
}

#[zbus::interface(name = "org.owls.Control1")]
impl Endpoint {
    async fn execute(
        &self,
        payload: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> String {
        let request = match decode(payload) {
            Ok(r) => r,
            Err(e) => return encode(&e),
        };
        if let Some(action) = access(&request)
            && !self.session
            && !matches!(
                tokio::time::timeout(Duration::from_secs(3), authorize(conn, &header, action))
                    .await,
                Ok(Ok(true))
            )
        {
            return encode(&Response::new(
                4,
                format!("Authorization required for {action}"),
            ));
        }
        encode(&dispatch(&self.queue, request).await)
    }
}

/// Session mode is only used with the in-memory simulator.
pub async fn serve(
    queue: mpsc::Sender<Call>,
    session: bool,
    ready: oneshot::Sender<()>,
) -> Result<(), Error> {
    let builder = if session {
        Builder::session()?
    } else {
        Builder::system()?
    };
    // A second instance must fail before its engine can start automation.
    let connection = builder
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .serve_at(PATH, Endpoint { queue, session })?
        .name(NAME)?
        .build()
        .await?;
    let _ = ready.send(());
    loop {
        let activity = connection.monitor_activity();
        if connection.is_closed() {
            return Err("D-Bus disconnected".into());
        }
        tokio::select! {
            _=activity=>(),
            _=tokio::time::sleep(Duration::from_secs(10))=>(),
        }
    }
}
