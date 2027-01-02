//! UI and CLI routing. Only hardware queries may fall back to a local reader.
use crate::core::{Action, Request, Response};
use crate::{daemon, ipc};
use std::time::{Duration, Instant};

mod aura;
#[cfg(any(windows, test))]
pub(crate) mod laptop;
pub(crate) mod refresh;
#[cfg(target_os = "linux")]
mod scroll;

fn user_preference(request: &Request) -> bool {
    matches!(&request.action, Action::Set { change } | Action::FirmwareGraphics { change } if change.kind == "trackpoint_scroll")
}

fn unavailable(error: ipc::Error) -> Response {
    Response::new(5, format!("Cannot reach the Owls service: {error}"))
}

pub async fn service_call(request: Request, timeout: Duration) -> Response {
    if aura::requested(&request) {
        return Response::new(3, "Motherboard lighting belongs to the user session");
    }
    if refresh::requested(&request) {
        return refresh::change(&request, timeout).await;
    }
    if user_preference(&request) {
        return Response::new(3, "TrackPoint scrolling belongs to the desktop session");
    }
    ipc::call(&request, timeout)
        .await
        .unwrap_or_else(unavailable)
}

pub async fn call(request: Request, timeout: Duration) -> Response {
    #[cfg(windows)]
    if !ipc::session() && laptop::request(&request.action) {
        return laptop::dispatch(request, timeout, false).await;
    }
    regular(request, timeout).await
}

#[cfg(all(windows, feature = "desktop"))]
pub(crate) async fn tray_call(request: Request, timeout: Duration) -> Response {
    if !ipc::session() && laptop::request(&request.action) {
        return laptop::dispatch(request, timeout, true).await;
    }
    regular(request, timeout).await
}

async fn regular(request: Request, timeout: Duration) -> Response {
    if aura::requested(&request) {
        return aura::change(&request, timeout).await;
    }
    if refresh::requested(&request) {
        return refresh::change(&request, timeout).await;
    }
    if user_preference(&request) {
        #[cfg(target_os = "linux")]
        return scroll::change(&request, timeout).await;
        #[cfg(not(target_os = "linux"))]
        return Response::new(3, "KWin Wayland is required");
    }
    if matches!(request.action, Action::Status | Action::Probe) && !ipc::session() {
        return status(&request, timeout).await;
    }
    machine(&request, timeout).await
}

async fn status(request: &Request, timeout: Duration) -> Response {
    let deadline = Instant::now() + timeout;
    let mut reply = machine(request, timeout).await;
    append_session(
        &mut reply,
        deadline,
        matches!(request.action, Action::Probe),
    )
    .await;
    reply
}

async fn append_session(reply: &mut Response, deadline: Instant, rescan: bool) {
    if reply.success
        && let Some(snapshot) = &mut reply.snapshot
    {
        #[cfg(target_os = "linux")]
        if scroll::eligible() {
            scroll::append(snapshot, deadline.saturating_duration_since(Instant::now())).await;
        }
        refresh::append(snapshot, deadline.saturating_duration_since(Instant::now())).await;
        aura::append(
            snapshot,
            deadline.saturating_duration_since(Instant::now()),
            rescan,
        )
        .await;
    }
}

async fn local_read(probe: bool, remaining: Duration) -> Response {
    if remaining.is_zero() {
        return Response::new(9, "Local hardware query timed out");
    }
    let read = tokio::task::spawn_blocking(move || daemon::local_status(probe));
    match tokio::time::timeout(remaining, read).await {
        Ok(Ok(response)) => response,
        Ok(Err(_)) => Response::new(8, "Local reader stopped"),
        Err(_) => Response::new(9, "Local hardware query timed out"),
    }
}

async fn machine(request: &Request, timeout: Duration) -> Response {
    let started = Instant::now();
    match ipc::call(request, timeout).await {
        Ok(response) => response,
        Err(_) if !ipc::session() && matches!(request.action, Action::Status | Action::Probe) => {
            let remaining = timeout.saturating_sub(started.elapsed());
            let probe = !request.dry_run && matches!(request.action, Action::Probe);
            local_read(probe, remaining).await
        }
        Err(error) => unavailable(error),
    }
}
