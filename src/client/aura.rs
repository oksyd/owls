//! User-session motherboard lighting. Only a locally opened and identified
//! HID collection may receive a lighting command. Services never proxy it.
use super::{Action, Duration, Instant, Request, Response, ipc, machine};
use crate::{
    core::{Failure, Outcome, Snapshot, Status, safety, strix},
    hal::aura::{self, Layout, Transport},
};
use serde_json::json;
use std::{
    hash::{BuildHasher, RandomState},
    sync::{LazyLock, Mutex},
};

#[cfg(test)]
mod tests;

const DEVICE: &str = "motherboard";
const UNSUPPORTED: &str = "No supported Aura motherboard controller detected";
const CHANGED: &str = "Aura controller or lighting layout changed. Preview again";
const TIMEOUT: &str = "Aura HID query timed out";

pub(super) fn requested(req: &Request) -> bool {
    matches!(&req.action, Action::Set { change }
        if matches!(change.kind.as_str(), "rgb_color" | "rgb_effect")
        && change.device.as_deref().is_none_or(|id| id == DEVICE))
        && !ipc::session()
}

fn supported(state: &Snapshot) -> bool {
    !state.simulated
        && strix(state)
        && !state.capabilities.iter().any(|cap| {
            cap.device == DEVICE && matches!(cap.kind.as_str(), "rgb_color" | "rgb_effect")
        })
}

fn user_session() -> bool {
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

fn attach(state: &mut Snapshot, error: Option<&Failure>) {
    for mut cap in safety::aura_controls(state.timestamp) {
        if let Some(error) = error {
            cap.writable = false;
            cap.verified = false;
            cap.choices.clear();
            cap.status = match error.code {
                3 => Status::Unsupported,
                4 => Status::PermissionDenied,
                6 => Status::Conflict,
                _ => Status::Error,
            };
            cap.condition = error.message.clone();
        }
        state.capabilities.push(cap);
    }
    if error.is_none()
        && !state
            .controllers
            .iter()
            .any(|name| name == safety::AURA_CONTROLLER)
    {
        state.controllers.push(safety::AURA_CONTROLLER.into());
    }
}

// Do not send firmware queries on every telemetry poll. This cache is for
// discovery only. Both preview and confirmation inspect a fresh handle.
fn discover(deadline: Instant, rescan: bool) -> Result<bool, Failure> {
    static KNOWN: Mutex<Option<String>> = Mutex::new(None);
    let Some((id, mut device)) = aura::open()? else {
        KNOWN.lock().unwrap().take();
        return Ok(false);
    };
    let mut known = KNOWN.lock().unwrap();
    if rescan || known.as_ref() != Some(&id) {
        *known = None;
        Layout::inspect(&mut device, deadline)?;
        *known = Some(id);
    }
    Ok(true)
}

pub(super) async fn append(state: &mut Snapshot, remaining: Duration, rescan: bool) {
    if !supported(state) || ipc::session() || !user_session() {
        return;
    }
    if remaining.is_zero() {
        attach(state, Some(&Failure::new(9, TIMEOUT)));
        return;
    }
    let budget = remaining.min(Duration::from_millis(800));
    let deadline = Instant::now() + budget;
    let read = tokio::task::spawn_blocking(move || discover(deadline, rescan));
    match tokio::time::timeout(budget, read).await {
        Ok(Ok(Ok(true))) => attach(state, None),
        Ok(Ok(Ok(false))) => (),
        Ok(Ok(Err(error))) => attach(state, Some(&error)),
        _ => attach(state, Some(&Failure::new(9, TIMEOUT))),
    }
}

pub(super) async fn change(request: &Request, timeout: Duration) -> Response {
    if !requested(request) || !user_session() {
        return Response::new(3, "Motherboard lighting belongs to the user session");
    }
    let deadline = Instant::now() + timeout;
    let mut initial = machine(&Request::new(Action::Status), timeout).await;
    if !initial.success {
        return initial;
    }
    let Some(mut state) = initial.snapshot.take().filter(supported) else {
        return Response::new(3, UNSUPPORTED);
    };
    let request = request.clone();
    // A blocking HID call must not outlive a failed confirmation and write
    // later. Wait for the worker, which checks the deadline before each send.
    tokio::task::spawn_blocking(move || {
        let result = aura::open().and_then(|device| {
            let (id, mut device) = device.ok_or_else(|| Failure::new(3, UNSUPPORTED))?;
            execute(&request, &mut state, &id, &mut device, deadline)
        });
        let mut reply = result.unwrap_or_else(|error| {
            if supported(&state) {
                attach(&mut state, Some(&error));
            }
            Response::new(error.code, error.message)
        });
        reply.snapshot = Some(state);
        reply
    })
    .await
    .unwrap_or_else(|_| Response::new(8, "Aura HID communication failed"))
}

fn execute(
    request: &Request,
    state: &mut Snapshot,
    identity: &str,
    io: &mut impl Transport,
    deadline: Instant,
) -> Result<Response, Failure> {
    let Action::Set { change } = &request.action else {
        return Err(Failure::new(2, UNSUPPORTED));
    };
    attach(state, None);
    let op = safety::prepare(state, change)?;
    if !safety::aura(&op.capability) {
        return Err(Failure::new(3, UNSUPPORTED));
    }
    let layout = Layout::inspect(io, deadline).inspect_err(|_| {
        // Never return provisional controls as available after a failed probe.
        state.capabilities.retain(|c| !safety::aura(c));
        state.controllers.retain(|c| c != safety::AURA_CONTROLLER);
    })?;
    let desired = op.desired();
    static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    let board = &state.motherboard;
    let revision = KEY.hash_one((
        &board.vendor,
        &board.model,
        &board.revision,
        &board.bios,
        identity,
        &layout,
        &change.kind,
        &desired,
    ));
    if request.expected_revision.is_some_and(|v| v != revision) {
        return Err(Failure::new(6, CHANGED));
    }
    state.revision = revision;
    let applying =
        !request.dry_run && request.confirmed && request.expected_revision == Some(revision);
    let mut reply = if applying {
        layout.apply(io, &op.control, deadline)?;
        let mut reply = Response::new(12, "Request accepted. Hardware readback unavailable.");
        reply.outcome = Some(Outcome::AcceptedWithoutReadback);
        reply
    } else if request.dry_run {
        Response::new(0, "Preview only")
    } else {
        Response::new(
            11,
            "Confirmation required. Review with --dry-run and use an interactive terminal",
        )
    };
    reply.data = json!([{
        "kind": change.kind, "device": DEVICE, "status": if applying { "unverified" } else { "preview" },
        "command": true, "manual_only": true, "confirmation": op.command_confirmation(),
        "previous": null, "desired": desired, "actual": null,
    }]);
    Ok(reply)
}
