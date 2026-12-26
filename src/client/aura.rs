//! Optional user-session OpenRGB client. Never connect from a service,
//! a simulated machine, or before verifying the physical baseboard.
use super::{Action, Duration, Instant, Request, Response, ipc, machine};
use crate::core::{Capability, Failure, Snapshot, Status, safety, strix};
use board::Board;
use sdk::Sdk;
use serde_json::json;
use std::{
    hash::{BuildHasher, RandomState},
    net::{Ipv4Addr, SocketAddrV4},
    sync::LazyLock,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    time,
};

mod board;
mod sdk;
#[cfg(test)]
mod tests;

const COLOR: &str = "rgb_color";
const EFFECT: &str = "rgb_effect";
const DEVICE: &str = "motherboard";
const SOURCE: &str = "OpenRGB SDK";
const CONTROLLER: &str = "OpenRGB";
const UNSUPPORTED: &str = "Requires one ASUS Aura USB motherboard with a fixed Aura Mainboard zone on a ROG STRIX desktop";
const DISABLED: &str =
    "Start a trusted local OpenRGB SDK server and set OWLS_OPENRGB=1 in your user session";
const CHANGED: &str = "OpenRGB controller or lighting changed. Preview again";
const SCOPE: &str =
    "OpenRGB software state only. Changes affect all populated zones on this controller";
const UNCERTAIN: &str = "OpenRGB may have applied the change. Check its state before retrying";
const TIMEOUT: &str = "Local OpenRGB SDK query timed out";

pub(super) fn requested(req: &Request) -> bool {
    matches!(&req.action, Action::Set { change }
        if matches!(change.kind.as_str(), COLOR | EFFECT)
        && change.device.as_deref().is_none_or(|id| id == DEVICE))
        && !ipc::session()
}

fn supported(state: &Snapshot) -> bool {
    !state.simulated
        && strix(state)
        && !state
            .capabilities
            .iter()
            .any(|cap| cap.device == DEVICE && matches!(cap.kind.as_str(), COLOR | EFFECT))
}

fn enabled() -> bool {
    if ipc::session() || std::env::var_os("OWLS_OPENRGB").as_deref() != Some("1".as_ref()) {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{getegid, geteuid, getgid, getuid};
        !geteuid().is_root() && getuid() == geteuid() && getgid() == getegid()
    }
    #[cfg(windows)]
    {
        crate::hal::win32::graphics::local_console()
    }
}

async fn connect() -> Result<TcpStream, Failure> {
    let endpoint = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 6742);
    let socket = TcpStream::connect(endpoint)
        .await
        .map_err(sdk::disconnected)?;
    socket.set_nodelay(true).map_err(sdk::disconnected)?;
    Ok(socket)
}

fn attach(state: &mut Snapshot, board: Result<&Board, &str>) {
    for kind in [COLOR, EFFECT] {
        let mut cap = Capability {
            id: format!("asus.motherboard.{kind}"),
            device: DEVICE.into(),
            kind: kind.into(),
            source: SOURCE.into(),
            controller: CONTROLLER.into(),
            persistence: "session".into(),
            updated_at: state.timestamp,
            ..Default::default()
        };
        match board {
            Ok(board) => {
                cap.readable = true;
                cap.writable = true;
                cap.verified = true;
                cap.status = Status::Available;
                if kind == COLOR {
                    cap.current = json!(board.color());
                    cap.condition = format!(
                        "{}. Setting a color selects Static. {SCOPE}",
                        board.color_label()
                    );
                } else {
                    cap.current = json!(board.effect());
                    cap.choices = board.choices();
                    cap.condition = SCOPE.into();
                }
            }
            Err(reason) => {
                cap.status = Status::Unavailable;
                cap.condition = reason.into();
            }
        }
        state.capabilities.push(cap);
    }
    if board.is_ok() && !state.controllers.iter().any(|name| name == CONTROLLER) {
        state.controllers.push(CONTROLLER.into());
    }
}

pub(super) async fn append(state: &mut Snapshot, remaining: Duration) {
    if !supported(state) {
        return;
    }
    if !enabled() {
        return attach(state, Err(DISABLED));
    }
    if remaining.is_zero() {
        return attach(state, Err(TIMEOUT));
    }
    let probe = async {
        Sdk::open(connect().await?)
            .await?
            .inspect(&state.motherboard.model, None)
            .await
    };
    match time::timeout(remaining.min(Duration::from_millis(500)), probe).await {
        Ok(Ok(board)) => attach(state, Ok(&board)),
        Ok(Err(err)) => attach(state, Err(&err.message)),
        Err(_) => attach(state, Err(TIMEOUT)),
    }
}

pub(super) async fn change(request: &Request, timeout: Duration) -> Response {
    if !requested(request) || !enabled() {
        return Response::new(3, DISABLED);
    }
    let started = Instant::now();
    let mut initial = machine(&Request::new(Action::Status), timeout).await;
    if !initial.success {
        return initial;
    }
    let Some(state) = initial.snapshot.take().filter(supported) else {
        return Response::new(3, UNSUPPORTED);
    };
    transact(
        request,
        state,
        timeout.saturating_sub(started.elapsed()),
        connect(),
    )
    .await
}

async fn transact<S: AsyncRead + AsyncWrite + Unpin>(
    request: &Request,
    state: Snapshot,
    remaining: Duration,
    open: impl Future<Output = Result<S, Failure>>,
) -> Response {
    if remaining.is_zero() {
        return Response::new(9, TIMEOUT);
    }
    let mut sent = false;
    let operation = async {
        let mut sdk = Sdk::open(open.await?).await?;
        execute(request, state, &mut sdk, &mut sent).await
    };
    match time::timeout(remaining.min(Duration::from_secs(3)), operation).await {
        Ok(Ok(response)) => response,
        // An interrupted write or a lost readback may already have changed
        // the software state. Never retry or roll back an uncertain binding.
        _ if sent => Response::new(12, UNCERTAIN),
        Ok(Err(err)) => Response::new(err.code, err.message),
        Err(_) => Response::new(9, TIMEOUT),
    }
}

async fn execute<S: AsyncRead + AsyncWrite + Unpin>(
    request: &Request,
    mut state: Snapshot,
    sdk: &mut Sdk<S>,
    sent: &mut bool,
) -> Result<Response, Failure> {
    let Action::Set { change } = &request.action else {
        return Err(Failure::new(2, UNSUPPORTED));
    };
    let initial = sdk.inspect(&state.motherboard.model, None).await?;
    attach(&mut state, Ok(&initial));
    let op = safety::prepare(&state, change)?;
    if op.capability.source != SOURCE || op.capability.device != DEVICE {
        return Err(Failure::new(3, UNSUPPORTED));
    }
    use crate::core::control::Control;
    let (Control::Color(desired) | Control::Effect(desired)) = &op.control else {
        return Err(Failure::new(2, "Invalid RGB value"));
    };
    let desired = desired.as_str();
    let target = initial.target(&change.kind, desired)?;
    static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    let board = &state.motherboard;
    let revision = KEY.hash_one((
        &board.vendor,
        &board.model,
        &board.revision,
        &board.bios,
        &initial,
        &change.kind,
        desired,
    ));
    if request.expected_revision.is_some_and(|v| v != revision) {
        return Err(Failure::new(6, CHANGED));
    }
    let (actual, status) = if request.dry_run {
        (&initial, "preview")
    } else if target == initial {
        (&initial, "unchanged")
    } else {
        if sdk.inspect(&board.model, Some(initial.id)).await? != initial {
            return Err(Failure::new(6, CHANGED));
        }
        *sent = true;
        sdk.update(&target).await?;
        if sdk.inspect(&board.model, Some(initial.id)).await? != target {
            return Err(Failure::new(12, UNCERTAIN));
        }
        state
            .capabilities
            .retain(|c| c.source != SOURCE || c.device != DEVICE);
        attach(&mut state, Ok(&target));
        (&target, "software_readback")
    };
    state.revision = revision;
    let mut reply = Response::new(
        0,
        if request.dry_run {
            "Preview only"
        } else {
            SCOPE
        },
    );
    let value = |b: &Board| {
        if change.kind == COLOR {
            json!(b.color())
        } else {
            json!(b.effect())
        }
    };
    reply.data = json!([{
        "kind": change.kind, "device": DEVICE, "status": status, "confirmation": op.capability.condition,
        "previous": op.capability.current, "desired": value(&target), "actual": value(actual),
        "previous_effect": initial.effect(), "desired_effect": target.effect(), "actual_effect": actual.effect(),
        "software_readback": true
    }]);
    reply.snapshot = Some(state);
    Ok(reply)
}
