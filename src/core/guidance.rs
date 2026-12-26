//! Explain the current snapshot without attempting a write. Every requested
//! value still has to pass safety::validate against a fresh snapshot.
use super::{Capability, Snapshot, Status, control::Control, safety};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Writable,
    Command,
    ReadOnly,
    Blocked(Reason),
}

impl Access {
    pub fn reason(self) -> Option<Reason> {
        match self {
            Self::Blocked(reason) => Some(reason),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reason {
    Restart,
    Authorize,
    StartService,
    Permission,
    Driver,
    GraphicsConflict,
    RestoreCharge,
    Conflict,
    ConnectAc,
    Power,
    Retry,
    Unverified,
    Blocked,
    Unsupported,
}

impl Reason {
    pub fn message(self) -> &'static str {
        match self {
            Self::Restart => "Restart the computer to finish the pending change.",
            Self::Authorize => "Reopen Owls as administrator on the active Windows desktop.",
            Self::StartService => "Start the Owls service and refresh.",
            Self::Permission => "Check access permissions for the hardware controller.",
            Self::Driver => "Check the device driver and scan again.",
            Self::GraphicsConflict => "Check external displays, GPU activity and pending restarts.",
            Self::RestoreCharge => "Resume normal charging and restore temporary thresholds first",
            Self::Conflict => "Check which other application controls this device.",
            Self::ConnectAc => "Connect AC power and refresh.",
            Self::Power => "Check the power source and refresh.",
            Self::Retry => "Refresh to retry the hardware query.",
            Self::Unverified => "Check the current setting and scan again.",
            Self::Blocked => "Review the device requirements before retrying.",
            Self::Unsupported => "The device exposes no supported control for this setting.",
        }
    }
}

pub(crate) fn session_control(state: &Snapshot, cap: &Capability) -> bool {
    (state.desktop_controls
        && !state.simulated
        && safety::laptop_channel(&cap.kind, Some(&cap.device)))
        || (cap.kind == "gpu_switch" && safety::rog_graphics(cap) && safety::desktop_rog(state))
        || (cap.kind == "trackpoint_scroll" && cap.controller == "KWin")
        || safety::desktop_refresh(cap)
        || safety::aura(cap)
}

pub(crate) fn can_control(state: &Snapshot, cap: &Capability) -> bool {
    state.service != "local" || session_control(state, cap)
}

pub fn inspect(state: &Snapshot, cap: &Capability, can_elevate: bool) -> Access {
    use Access::*;
    let kind = cap.kind.as_str();
    let pending = matches!(kind, "gpu_switch" | "gpu_pending")
        .then(|| state.capabilities.iter().find(|c| c.kind == "gpu_pending"))
        .flatten();
    if pending.is_some_and(|c| c.reboot)
        || (kind == "firmware_pending_reboot" && cap.current == true)
        || (cap.reboot && !cap.current["pending"].is_null())
    {
        return Blocked(Reason::Restart);
    }
    match cap.status {
        Status::DriverMissing => return Blocked(Reason::Driver),
        Status::Conflict if kind == "gpu_switch" => return Blocked(Reason::GraphicsConflict),
        Status::Conflict => return Blocked(Reason::Conflict),
        Status::Unsupported => return Blocked(Reason::Unsupported),
        Status::Error => return Blocked(Reason::Retry),
        _ => {}
    }
    let active = |other: &str| {
        state.capabilities.iter().any(|candidate| {
            candidate.device == cap.device && candidate.kind == other && candidate.current == true
        })
    };
    if (matches!(
        kind,
        "battery_charge_limit" | "battery_charge_threshold" | "battery_pause"
    ) && active("battery_full"))
        || (kind == "battery_full" && cap.current == false && active("battery_pause"))
    {
        return Blocked(Reason::RestoreCharge);
    }
    let local = !can_control(state, cap);
    if can_elevate
        && !state.simulated
        && !state.desktop_controls
        && safety::laptop_channel(kind, Some(&cap.device))
        && (pending.is_some()
            || matches!(cap.status, Status::ReadOnly | Status::PermissionDenied)
            || (safety::rog_graphics(cap)
                && matches!(cap.status, Status::Unavailable | Status::Unverified))
            || (cap.status == Status::Available && (local || !cap.writable)))
    {
        return Blocked(Reason::Authorize);
    }
    if pending.is_some() {
        return Blocked(Reason::Unverified);
    }
    let control = Control::supports(kind);
    if control
        && local
        && !state.simulated
        && match state.device.os.split_whitespace().next() {
            Some(os) if os.eq_ignore_ascii_case("linux") => true,
            Some(os) if os.eq_ignore_ascii_case("windows") => false,
            _ => cfg!(target_os = "linux"),
        }
        && matches!(
            cap.status,
            Status::ReadOnly | Status::PermissionDenied | Status::Available
        )
    {
        return Blocked(Reason::StartService);
    }
    match cap.status {
        Status::PermissionDenied => return Blocked(Reason::Permission),
        Status::Unavailable => return Blocked(Reason::Retry),
        Status::Unverified => return Blocked(Reason::Unverified),
        Status::Blocked => return Blocked(Reason::Blocked),
        Status::Available if control && cap.writable && !local => {}
        _ => return ReadOnly,
    }
    let command = !state.simulated && safety::asus_command(cap);
    if !cap.verified
        || cap.id.is_empty()
        || (!command && (!cap.readable || cap.current.is_null() || cap.persistence == "command"))
    {
        return Blocked(Reason::Unverified);
    }
    // Only block a channel when the power requirement applies to every
    // alternative. A battery-powered ROG can still move from Hybrid to Eco.
    let needs_ac = match kind {
        "gpu_switch" if !state.simulated => {
            if !safety::native_graphics(cap)
                || !matches!(cap.current.as_str(), Some("hybrid" | "eco" | "discrete"))
            {
                return Blocked(Reason::Unverified);
            }
            // Keeping the physical mode can still turn off Optimized when
            // power telemetry disappears. Target validation gates any switch.
            if state.ac_connected.is_none()
                && cap.choices.iter().any(|mode| cap.current == *mode)
                && state
                    .capabilities
                    .iter()
                    .any(|c| c.kind == "gpu_policy" && c.current == "auto")
            {
                return Writable;
            }
            cap.current == "discrete"
                || (cap.current == "hybrid" && !cap.choices.iter().any(|v| v == "eco"))
        }
        "cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target" => command,
        "battery_pause" | "battery_full" if !state.simulated && cap.current == false => true,
        _ => return if command { Command } else { Writable },
    };
    match state.ac_connected {
        None => Blocked(Reason::Power),
        Some(false) if needs_ac => Blocked(Reason::ConnectAc),
        _ if command => Command,
        _ => Writable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn switch() -> Capability {
        Capability {
            id: "asus.gpu.mode".into(),
            device: "system".into(),
            kind: "gpu_switch".into(),
            source: "ATKACPI".into(),
            controller: "asus-sci".into(),
            status: Status::Available,
            verified: true,
            readable: true,
            writable: true,
            current: json!("hybrid"),
            choices: vec!["hybrid".into(), "eco".into(), "discrete".into()],
            ..Default::default()
        }
    }

    #[test]
    fn pending_restart_takes_priority_over_authorization() {
        let mut cap = switch();
        cap.status = Status::PermissionDenied;
        let mut s = Snapshot::default();
        assert_eq!(inspect(&s, &cap, true).reason(), Some(Reason::Authorize));
        assert_eq!(inspect(&s, &cap, false).reason(), Some(Reason::Permission));
        s.capabilities.push(Capability {
            kind: "gpu_pending".into(),
            reboot: true,
            ..Default::default()
        });
        assert_eq!(inspect(&s, &cap, true).reason(), Some(Reason::Restart));
    }

    #[test]
    fn a_missing_driver_or_unknown_reading_does_not_grant_write_access() {
        let mut cap = switch();
        let s = Snapshot::default();
        cap.status = Status::DriverMissing;
        assert_eq!(inspect(&s, &cap, true).reason(), Some(Reason::Driver));
        cap.status = Status::Available;
        cap.current = json!("unknown");
        assert_eq!(inspect(&s, &cap, false).reason(), Some(Reason::Unverified));
    }

    #[test]
    fn graphics_conflicts_need_different_checks_than_other_controllers() {
        let cap = Capability {
            status: Status::Conflict,
            ..switch()
        };
        assert_eq!(
            inspect(&Snapshot::default(), &cap, true).reason(),
            Some(Reason::GraphicsConflict)
        );
    }

    #[test]
    fn temporary_charging_only_blocks_thresholds_on_the_same_pack() {
        let mut cap = Capability {
            kind: "battery_charge_threshold".into(),
            device: "BAT0".into(),
            status: Status::ReadOnly,
            ..Default::default()
        };
        let s = Snapshot {
            capabilities: vec![Capability {
                kind: "battery_full".into(),
                device: "BAT0".into(),
                current: json!(true),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            inspect(&s, &cap, true).reason(),
            Some(Reason::RestoreCharge)
        );
        cap.device = "BAT1".into();
        assert_eq!(inspect(&s, &cap, false), Access::ReadOnly);
    }

    #[test]
    fn battery_allows_eco_but_not_a_mux_change() {
        let mut cap = switch();
        let mut s = Snapshot {
            ac_connected: Some(false),
            ..Default::default()
        };
        assert_eq!(inspect(&s, &cap, false), Access::Writable);
        cap.current = json!("discrete");
        assert_eq!(inspect(&s, &cap, false).reason(), Some(Reason::ConnectAc));
        s.ac_connected = None;
        assert_eq!(inspect(&s, &cap, false).reason(), Some(Reason::Power));
    }

    #[test]
    fn only_documented_commands_can_lack_readback() {
        let mut cap = Capability {
            kind: "keyboard_backlight".into(),
            device: "keyboard".into(),
            id: "asus.keyboard_backlight".into(),
            source: "HID".into(),
            persistence: "command".into(),
            readable: false,
            current: json!(null),
            ..switch()
        };
        let s = Snapshot::default();
        assert_eq!(inspect(&s, &cap, false), Access::Command);
        cap.source.clear();
        assert_eq!(inspect(&s, &cap, false).reason(), Some(Reason::Unverified));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_readings_do_not_all_require_a_service() {
        let s = Snapshot {
            service: "local".into(),
            ..Default::default()
        };
        let mut cap = Capability {
            kind: "gpu_monitoring".into(),
            status: Status::ReadOnly,
            ..Default::default()
        };
        assert_eq!(inspect(&s, &cap, false), Access::ReadOnly);
        cap.kind = "trackpoint_scroll".into();
        cap.controller = "KWin".into();
        assert_eq!(inspect(&s, &cap, false), Access::ReadOnly);
        cap.kind = "cpu_boost".into();
        assert_eq!(
            inspect(&s, &cap, false).reason(),
            Some(Reason::StartService)
        );
    }
}
