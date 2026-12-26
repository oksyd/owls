//! User-session display controls. Machine services never alter a user's desktop.
use super::*;
use crate::core::{Capability, Failure, Snapshot, Status, safety};
use serde_json::json;
use std::{
    hash::{BuildHasher, RandomState},
    sync::LazyLock,
};
#[cfg(target_os = "linux")]
#[path = "refresh/mutter.rs"]
mod desktop;
#[cfg(windows)]
#[path = "refresh/windows.rs"]
mod desktop;
#[cfg(any(windows, test))]
mod guard;
#[cfg(windows)]
pub(crate) use desktop::guard_entry;

const KIND: &str = "display_refresh_rate";
const UNSUPPORTED: &str = "No verified internal panel with automatic display recovery is available";
const CHANGED: &str = "The display configuration changed. Preview again";
const RESTORED: &str = "The original refresh rate was restored";
const UNVERIFIED: &str = "The active display mode could not be verified";

#[derive(Clone, PartialEq, Eq, Hash)]
struct Panel {
    binding: desktop::Binding,
    name: String,
    current: u32,
    millihz: u32,
    rates: Vec<u32>,
    writable: bool,
}

impl Panel {
    fn revision(&self, hz: u32) -> u64 {
        static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);
        KEY.hash_one((self, hz))
    }

    fn attach(&self, state: &mut Snapshot) {
        // Replace only the cached Windows entry for the same physical panel.
        #[cfg(windows)]
        state.capabilities.retain(|c| {
            !(c.kind == KIND && c.device == self.binding.device && c.source == "QueryDisplayConfig")
        });
        let unique = !state.capabilities.iter().any(|c| c.kind == KIND);
        if state
            .capabilities
            .iter()
            .any(|c| c.kind == KIND && c.device == "internal")
        {
            return;
        }
        let writable = unique && self.writable && self.rates.len() > 1;
        let condition = if writable {
            desktop::CONFIRM
        } else {
            UNSUPPORTED
        };
        state.capabilities.push(Capability {
            id: "display.internal.refresh".into(),
            device: "internal".into(),
            kind: KIND.into(),
            controller: desktop::CONTROLLER.into(),
            source: desktop::SOURCE.into(),
            current: json!(self.current),
            unit: "Hz".into(),
            choices: self.rates.iter().map(u32::to_string).collect(),
            condition: format!(
                "{} · {:.3} Hz · {condition}",
                self.name,
                f64::from(self.millihz) / 1000.0
            ),
            status: if writable {
                Status::Available
            } else {
                Status::ReadOnly
            },
            readable: true,
            verified: true,
            writable,
            persistence: desktop::PERSISTENCE.into(),
            updated_at: state.timestamp,
            ..Default::default()
        });
    }
}

pub(super) fn requested(req: &Request) -> bool {
    matches!(&req.action, Action::Set{change} if change.kind==KIND) && !ipc::session()
}

fn supported(s: &Snapshot) -> bool {
    if s.simulated || s.device.kind != "laptop" {
        return false;
    }
    let vendor = s.device.vendor.to_ascii_lowercase();
    (vendor.starts_with("asus") || vendor == "lenovo" || vendor == "ibm") && desktop::eligible()
}

pub(super) async fn append(state: &mut Snapshot, remaining: Duration) {
    if supported(state) {
        match tokio::time::timeout(remaining.min(Duration::from_millis(250)), desktop::probe())
            .await
        {
            Ok(Some(panel)) => panel.attach(state),
            Ok(None) => (),
            Err(_) => state.deferred.push(KIND),
        }
    }
}

pub(super) async fn change(request: &Request, timeout: Duration) -> Response {
    if !requested(request) || !desktop::eligible() {
        return Response::new(3, UNSUPPORTED);
    }
    #[cfg(windows)]
    let mut initial = super::laptop::dispatch(Request::new(Action::Status), timeout, false).await;
    #[cfg(not(windows))]
    let mut initial = machine(&Request::new(Action::Status), timeout).await;
    if !initial.success {
        return initial;
    }
    let Some(state) = initial.snapshot.take().filter(supported) else {
        return Response::new(3, UNSUPPORTED);
    };
    let Ok(Some(panel)) =
        tokio::time::timeout(timeout.min(Duration::from_secs(4)), desktop::probe()).await
    else {
        return Response::new(3, UNSUPPORTED);
    };
    execute(request, state, &panel, desktop::apply).await
}

async fn execute(
    request: &Request,
    mut state: Snapshot,
    panel: &Panel,
    apply: impl AsyncFnOnce(&Panel, u32, bool) -> Result<Panel, Failure>,
) -> Response {
    #[cfg(windows)]
    state
        .capabilities
        .retain(|cap| !safety::desktop_refresh(cap));
    panel.attach(&mut state);
    let Action::Set { change } = &request.action else {
        return Response::new(2, UNSUPPORTED);
    };
    let operation = match safety::prepare(&state, change) {
        Ok(op) if op.capability.source == desktop::SOURCE && op.capability.device == "internal" => {
            op
        }
        Ok(_) => return Response::new(3, UNSUPPORTED),
        Err(e) => return Response::new(e.code, e.message),
    };
    let crate::core::control::Control::RefreshRate(hz) = operation.control else {
        return Response::new(2, "Unsupported refresh rate");
    };
    if !panel.rates.contains(&hz) {
        return Response::new(2, "Unsupported refresh rate");
    }
    let revision = panel.revision(hz);
    if request.expected_revision.is_some_and(|r| r != revision) {
        return Response::new(6, CHANGED);
    }
    let mut reply = Response::new(0, "Preview only");
    let mut status = "preview";
    let mut active = panel.clone();
    if !request.dry_run && (!request.confirmed || request.expected_revision.is_none()) {
        reply = Response::new(11, "Preview and confirm the display change");
    } else if !request.dry_run && hz == panel.current {
        status = "unchanged";
        reply = Response::new(0, "Unchanged");
    } else {
        match apply(panel, hz, request.dry_run).await {
            Ok(updated) if !request.dry_run => {
                if updated.current != hz {
                    return Response::new(12, UNVERIFIED);
                }
                reply = Response::new(0, "Verified");
                status = "verified";
                active = updated;
                state
                    .capabilities
                    .retain(|cap| cap.kind != KIND || cap.device != "internal");
                active.attach(&mut state);
            }
            Ok(_) => (),
            Err(e) => return Response::new(e.code, e.message),
        }
    }
    state.revision = revision;
    reply.data = json!([{"kind":KIND,"device":"internal","previous":panel.current,"desired":hz,
       "actual":active.current,"status":status,"confirmation":desktop::CONFIRM,"actual_hz":f64::from(active.millihz)/1000.0}]);
    reply.snapshot = Some(state);
    reply
}
