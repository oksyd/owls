//! Only the active Windows desktop can verify the internal panel and GPU clients.
//! Keep direct, elevated laptop controls separate from service policies.
#[cfg(windows)]
use super::*;
use crate::core::{Action, Snapshot, Status, safety};

pub(crate) fn request(action: &Action) -> bool {
    match action {
        Action::Status | Action::Probe | Action::GpuProcesses => true,
        Action::FirmwareGraphics { change } => change.kind == "gpu_switch",
        Action::Set { change } => match change.kind.as_str() {
            "rgb_color" | "rgb_effect" => change.device.as_deref() == Some("keyboard"),
            "gpu_switch"
            | "performance_profile"
            | "thermal_profile"
            | "cpu_boost"
            | "cpu_power_limit"
            | "gpu_power_limit"
            | "gpu_temperature_target"
            | "display_brightness"
            | "keyboard_backlight"
            | "firmware"
            | "display_panel_overdrive"
            | "display_auto_brightness"
            | "display_mini_led"
            | "rgb_lightbar"
            | "boot_sound"
            | "mcu_powersave"
            | "lid_resume"
            | "battery_charge_threshold"
            | "battery_charge_limit"
            | "battery_full" => true,
            _ => false,
        },
        _ => false,
    }
}

pub(crate) fn can_attach(state: &Snapshot) -> bool {
    // Session 0 can see a pending MUX record but cannot verify the internal
    // display after a reboot. The desktop reads the same record independently.
    let native = |c: &crate::core::Capability| {
        safety::rog_graphics(c)
            || (safety::thinkpad_graphics(c) && c.controller == "Lenovo BIOS WMI")
    };
    let graphics = state.capabilities.iter().any(native);
    !state.simulated
        && !state.capabilities.iter().any(|cap| {
            (cap.writable && !safety::aura(cap) && !safety::desktop_refresh(cap))
                || (cap.kind == "gpu_switch" && !native(cap))
                || (cap.kind == "gpu_pending" && !graphics)
                || (cap.kind == "gpu_policy" && cap.current == "auto")
        })
}

fn merge(state: &mut Snapshot, mut desktop: Snapshot, use_desktop_revision: bool) -> bool {
    if state.device.vendor != desktop.device.vendor
        || state.device.model != desktop.device.model
        || state.motherboard != desktop.motherboard
        || desktop.simulated
    {
        return false;
    }
    // A service may be able to read the mode even when the desktop cannot
    // open the interface. Use only this query's matching, read-only sample.
    // Never copy authorization, choices or a mode over a pending transition.
    if !use_desktop_revision
        && !state.simulated
        && !state
            .capabilities
            .iter()
            .chain(&desktop.capabilities)
            .any(|cap| cap.kind == "gpu_pending")
        && let Some(local) = desktop
            .capabilities
            .iter_mut()
            .find(|cap| safety::rog_graphics(cap))
        && matches!(local.status, Status::Unavailable | Status::PermissionDenied)
        && !local.writable
        && local.current.is_null()
        && let Some(sample) = state.capabilities.iter().find(|cap| {
            safety::rog_graphics(cap)
                && cap.source == local.source
                && cap.verified
                && cap.readable
                && !cap.writable
                && cap.updated_at == state.timestamp
                && matches!(cap.current.as_str(), Some("eco" | "hybrid" | "discrete"))
        })
    {
        local.current = sample.current.clone();
        local.updated_at = sample.updated_at;
        local.readable = true;
    }
    // Keep controls owned by the user session and policy metadata from IPC.
    // Never leave stale service copies of writable channels alongside them.
    state
        .capabilities
        .retain(|c| safety::aura(c) || c.kind == "display_refresh_rate");
    state.capabilities.extend(
        desktop
            .capabilities
            .into_iter()
            .filter(|c| c.kind != "display_refresh_rate" && !safety::aura(c)),
    );
    state.desktop_controls = true;
    state.batteries = desktop.batteries;
    state.sensors = desktop.sensors;
    state.controllers = desktop.controllers;
    state.gpu = desktop.gpu;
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
        status(&request, timeout).await
    } else {
        status(&Request::new(Action::Status), timeout).await
    };
    let remaining = timeout.saturating_sub(start.elapsed());
    let Some(state) = base.snapshot.as_mut().filter(|s| {
        base.success && crate::providers::generic::supported_laptop(s) && can_attach(s)
    }) else {
        return if query {
            base
        } else {
            machine(&request, remaining).await
        };
    };
    if !win32::graphics::local_console() || !win32::elevated().unwrap_or(false) {
        return if query {
            base
        } else {
            Response::new(4, "Run Owls as administrator on the active Windows desktop")
        };
    }
    if !tray
        && !request.dry_run
        && matches!(&request.action, Action::Set { change } if change.kind == "gpu_switch" && change.value == "auto")
    {
        return Response::new(
            3,
            "Select Optimized in the Owls tray to follow power changes",
        );
    }
    if !tray
        && !request.dry_run
        && matches!(&request.action, Action::Set { change } if change.kind == "battery_full" && change.value == true)
    {
        return Response::new(
            3,
            "Start temporary full charge in the Owls tray so thresholds can be restored",
        );
    }
    let device = state.device.clone();
    let board = state.motherboard.clone();
    let task = tokio::task::spawn_blocking(move || {
        if start.elapsed() >= timeout {
            return Response::new(9, "Local hardware query timed out");
        }
        daemon::desktop_controls(request, &device, &board)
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
                state.alerts.push("Laptop identity changed".into());
                return base;
            }
            return Response::new(6, "Laptop identity changed");
        }
        result.snapshot = base.snapshot;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Capability, Change};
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
    fn desktop_only_handles_direct_laptop_requests() {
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
        assert!(request(&change("performance_profile")));
        assert!(request(&change("display_brightness")));
        assert!(request(&change("battery_charge_threshold")));
        assert!(!request(&change("display_refresh_rate")));
        assert!(!request(&change("rgb_color")));
        assert!(!request(&change("pump_mode")));
    }

    #[test]
    fn desktop_accepts_both_native_rog_interfaces_for_the_gpu_only() {
        let mut state = Snapshot::default();
        for source in ["ATKACPI", "AsusAtkWmi_WMNB"] {
            state.capabilities = vec![Capability {
                source: source.into(),
                ..rog()
            }];
            assert!(can_attach(&state));
            let cap = &mut state.capabilities[0];
            cap.readable = true;
            cap.writable = true;
            cap.verified = true;
            cap.status = crate::core::Status::Available;
            assert!(safety::desktop_rog(&state));
            state.capabilities[0].id = "asus.thermal_profile".into();
            assert!(!safety::desktop_rog(&state));
        }
        state.capabilities = vec![Capability {
            source: "WMI".into(),
            ..rog()
        }];
        assert!(!can_attach(&state));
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
    fn service_mode_is_only_a_reading_when_desktop_access_fails() {
        let service = Snapshot {
            timestamp: 50,
            capabilities: vec![Capability {
                current: json!("eco"),
                updated_at: 50,
                status: Status::ReadOnly,
                verified: true,
                readable: true,
                ..rog()
            }],
            ..Default::default()
        };
        let mut desktop = Snapshot {
            capabilities: vec![Capability {
                status: Status::PermissionDenied,
                ..rog()
            }],
            ..Default::default()
        };
        let merged = |desktop: &Snapshot, action| {
            let mut state = service.clone();
            assert!(merge(&mut state, desktop.clone(), action));
            state.capabilities.remove(0)
        };
        let mode = merged(&desktop, false);
        assert_eq!(mode.current, "eco");
        assert_eq!(mode.status, Status::PermissionDenied);
        assert!(mode.readable && !mode.writable && !mode.verified && mode.choices.is_empty());
        assert!(merged(&desktop, true).current.is_null());
        desktop.capabilities[0].source = "AsusAtkWmi_WMNB".into();
        assert!(merged(&desktop, false).current.is_null());
        desktop.capabilities[0].source = "ATKACPI".into();
        desktop.capabilities.push(Capability {
            kind: "gpu_pending".into(),
            ..Default::default()
        });
        assert!(merged(&desktop, false).current.is_null());
    }

    #[test]
    fn desktop_replaces_stale_controls_and_uses_its_preview_revision() {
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
        assert!(s.desktop_controls);
        assert_eq!(s.capabilities[0].kind, "gpu_switch");
        assert!(s.capabilities[1].writable);
        s.capabilities.push(Capability {
            kind: "display_refresh_rate".into(),
            ..Default::default()
        });
        assert!(merge(&mut s, other, true));
        assert_eq!(s.capabilities.len(), 3);
        assert!(
            !serde_json::to_string(&s)
                .unwrap()
                .contains("desktop_controls")
        );
        assert_eq!(s.revision, 42);
        assert_eq!(s.service, "local");
    }
}
