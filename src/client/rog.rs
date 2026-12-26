//! The Windows service can monitor the PC from session 0. Only the active
//! desktop can validate the internal display and its GPU clients.
#[cfg(windows)]
use super::*;
use crate::core::{Action, Capability, Snapshot, safety};

pub(super) fn request(action: &Action) -> bool {
    matches!(
        action,
        Action::Status | Action::Probe | Action::GpuProcesses
    ) || matches!(action, Action::Set { change } if change.kind == "gpu_switch")
}

fn can_attach(state: &Snapshot) -> bool {
    // Session 0 can see a pending MUX record but cannot verify the internal
    // display after a reboot. The desktop reads the same record independently.
    let rog = state.capabilities.iter().any(safety::rog_graphics);
    !state.simulated
        && !state.capabilities.iter().any(|cap| {
            (cap.kind == "gpu_switch" && (cap.writable || !safety::rog_graphics(cap)))
                || (cap.kind == "gpu_pending" && !rog)
                || (cap.kind == "gpu_policy" && cap.current == "auto")
        })
}

fn merge(state: &mut Snapshot, desktop: Snapshot, use_desktop_revision: bool) -> bool {
    if state.device.vendor != desktop.device.vendor
        || state.device.model != desktop.device.model
        || state.motherboard != desktop.motherboard
        || desktop.simulated
        || !desktop.capabilities.iter().any(safety::rog_graphics)
    {
        return false;
    }
    let graphics =
        |c: &Capability| matches!(c.kind.as_str(), "gpu_switch" | "gpu_pending" | "gpu_policy");
    state.capabilities.retain(|c| !graphics(c));
    state
        .capabilities
        .extend(desktop.capabilities.into_iter().filter(graphics));
    state.ac_connected = desktop.ac_connected;
    state.alerts.extend(desktop.alerts);
    if use_desktop_revision {
        state.revision = desktop.revision;
    }
    true
}

#[cfg(windows)]
pub(super) async fn dispatch(request: Request, timeout: Duration, tray: bool) -> Response {
    use crate::hal::win32;
    let query = matches!(request.action, Action::Status | Action::Probe);
    let start = Instant::now();
    let mut base = if query {
        regular(request.clone(), timeout).await
    } else {
        machine(&Request::new(Action::Status), timeout).await
    };
    let remaining = timeout.saturating_sub(start.elapsed());
    let Some(state) = base
        .snapshot
        .as_mut()
        .filter(|s| base.success && crate::providers::generic::is_rog_notebook(s) && can_attach(s))
    else {
        return if query {
            base
        } else {
            regular(request, remaining).await
        };
    };
    if !win32::graphics::local_console() || !win32::elevated().unwrap_or(false) {
        return if query {
            base
        } else {
            Response::new(4, "Run Owls as administrator on the active Windows desktop")
        };
    }
    if !tray && matches!(&request.action, Action::Set { change } if change.value == "auto") {
        return Response::new(
            3,
            "Select Optimized in the Owls tray to follow power changes",
        );
    }
    let task = tokio::task::spawn_blocking(move || {
        if start.elapsed() >= timeout {
            return Response::new(9, "Local hardware query timed out");
        }
        daemon::desktop_graphics(request)
    });
    let mut result = match tokio::time::timeout(remaining, task).await {
        Ok(Ok(reply)) => reply,
        Ok(Err(_)) => Response::new(8, "Local reader stopped"),
        Err(_) => Response::new(9, "Local hardware query timed out"),
    };
    if query && !result.success {
        state.alerts.push(result.message);
        return base;
    }
    if let Some(desktop) = result.snapshot.take() {
        if !merge(state, desktop, !query) {
            if query {
                state.alerts.push("ASUS device identity changed".into());
                return base;
            }
            return Response::new(6, "ASUS device identity changed");
        }
        result.snapshot = base.snapshot;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Change;
    use serde_json::json;

    fn rog() -> Capability {
        Capability {
            kind: "gpu_switch".into(),
            id: "asus.gpu.mode".into(),
            device: "system".into(),
            source: "ATKACPI".into(),
            controller: "asus-sci".into(),
            ..Default::default()
        }
    }

    #[test]
    fn desktop_only_handles_direct_gpu_requests() {
        let change = |key: &str| Action::Set {
            change: Change {
                kind: key.into(),
                device: None,
                value: json!("eco"),
            },
        };
        assert!(request(&Action::Probe));
        assert!(request(&Action::Status));
        assert!(request(&Action::GpuProcesses));
        assert!(request(&change("gpu_switch")));
        assert!(!request(&change("performance_profile")));
        assert!(!request(&change("display_brightness")));
    }

    #[test]
    fn respect_existing_controls_and_recheck_rog_restart_records() {
        let mut s = Snapshot::default();
        s.capabilities.push(Capability {
            kind: "gpu_pending".into(),
            ..Default::default()
        });
        assert!(!can_attach(&s));
        s.capabilities.push(rog());
        assert!(can_attach(&s));
        s.simulated = true;
        assert!(!can_attach(&s));
        s.simulated = false;
        s.capabilities[1].writable = true;
        assert!(!can_attach(&s));
        s.capabilities[1].writable = false;
        s.capabilities[0].kind = "gpu_policy".into();
        s.capabilities[0].current = json!("auto");
        assert!(!can_attach(&s));
        s.capabilities.remove(0);
        s.capabilities[0].controller = "Lenovo BIOS WMI".into();
        assert!(!can_attach(&s));
    }

    #[test]
    fn desktop_only_merges_matching_graphics_and_its_preview_revision() {
        let mut s = Snapshot {
            revision: 11,
            service: "local".into(),
            capabilities: vec![
                rog(),
                Capability {
                    kind: "keyboard_backlight".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let mut other = Snapshot {
            revision: 42,
            ac_connected: Some(true),
            alerts: vec!["GPU change failed".into()],
            capabilities: vec![
                Capability {
                    writable: true,
                    ..rog()
                },
                Capability {
                    kind: "battery_charge_limit".into(),
                    writable: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        other.motherboard.model = "GU604".into();
        assert!(!merge(&mut s, other.clone(), true));
        assert_eq!(s.revision, 11);
        s.motherboard = other.motherboard.clone();
        assert!(merge(&mut s, other.clone(), false));
        assert_eq!(s.revision, 11);
        assert_eq!(s.ac_connected, Some(true));
        assert_eq!(s.alerts.len(), 1);
        assert_eq!(s.capabilities.len(), 2);
        assert_eq!(s.capabilities[0].kind, "keyboard_backlight");
        assert!(s.capabilities[1].writable);
        assert!(merge(&mut s, other, true));
        assert_eq!(s.revision, 42);
        assert_eq!(s.service, "local");
    }
}
