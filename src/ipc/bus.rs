use super::*;
use std::collections::HashMap;
use zbus::{Connection, Proxy, connection::Builder, message::Header, zvariant::Value};

const NAME: &str = "org.owls.Daemon1";
const PATH: &str = "/org/owls/Daemon1";
const INTERFACE: &str = "org.owls.Control1";

pub(super) async fn exchange(raw: &str, interactive: bool) -> Result<String, Error> {
    let conn = if session() {
        Connection::session().await?
    } else {
        Connection::system().await?
    };
    let proxy = Proxy::new(&conn, NAME, PATH, INTERFACE).await?;
    if interactive {
        return proxy
            .call_with_flags(
                "Execute",
                zbus::proxy::MethodFlags::AllowInteractiveAuth.into(),
                &(raw,),
            )
            .await?
            .ok_or_else(|| "Missing D-Bus reply".into());
    }
    Ok(proxy.call("Execute", &(raw,)).await?)
}

struct Endpoint {
    queue: mpsc::Sender<Call>,
    session: bool,
}

async fn authorize(
    conn: &Connection,
    header: &Header<'_>,
    action: &str,
    interactive: bool,
) -> Result<bool, Error> {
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
    let cancellation = format!("owls-{}-{}", name, header.primary().serial_num());
    let args = (
        subject,
        action,
        HashMap::<&str, &str>::new(),
        u32::from(interactive),
        cancellation.as_str(),
    );
    let check = policy.call("CheckAuthorization", &args);
    let timeout = Duration::from_secs(if interactive { 24 } else { 2 });
    let result: ((bool, bool, HashMap<String, String>),) =
        match tokio::time::timeout(timeout, check).await {
            Ok(reply) => reply?,
            Err(_) => {
                let _ = policy
                    .call_noreply("CancelCheckAuthorization", &(cancellation,))
                    .await;
                return Ok(false);
            }
        };
    // Do not enqueue a delayed operation after the caller closed the dialog or exited.
    Ok(result.0.0 && bus.name_has_owner(name.clone().into()).await?)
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
        let interactive = header
            .primary()
            .flags()
            .contains(zbus::message::Flags::AllowInteractiveAuth);
        let deadline = Duration::from_secs(if interactive { 25 } else { 3 });
        if let Some(action) = access(&request)
            && !self.session
            && !matches!(
                tokio::time::timeout(deadline, authorize(conn, &header, action, interactive)).await,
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
