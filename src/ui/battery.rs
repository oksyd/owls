//! Pack-specific readings, control ordering and temporary charge recovery.
use super::{
    BatteryState, Capability, Control, Flyout, Snapshot, Status, Words, device_label, local_time,
    value,
};
use slint::{ComponentHandle, SharedString};

pub(super) fn packs(ui: &Flyout, s: &Snapshot) -> Vec<BatteryState> {
    let metric = |n: Option<f64>, unit: &str| {
        n.filter(|v| v.is_finite() && *v >= 0.)
            .map(|v| SharedString::from(value(Some(v), unit)))
            .unwrap_or_default()
    };
    s.batteries
        .iter()
        .map(|b| BatteryState {
            id: device_label(ui, s, &b.id).into(),
            model: b.model.as_str().into(),
            status: b.status.as_str().into(),
            percent: b.percent.filter(|n| n.is_finite()).unwrap_or(-1.) as f32,
            value: value(b.percent, "%").into(),
            health: metric(b.health_percent, "%"),
            stored: metric(b.remaining_wh, " Wh"),
            // Windows supplies signed rates. The status carries the direction.
            power: match b.status.as_str() {
                "Charging" | "Discharging" => metric(b.power_watts.map(f64::abs), " W"),
                _ => Default::default(),
            },
            full: metric(b.full_wh.filter(|n| *n > 0.), " Wh"),
            design: metric(b.design_wh.filter(|n| *n > 0.), " Wh"),
            cycles: b.cycles.map(|n| n.to_string().into()).unwrap_or_default(),
        })
        .collect()
}

pub(super) fn order(channels: &mut [&Capability], s: &Snapshot, target: &str) {
    // Keep each pack's actions together even when the provider appends
    // all temporary charge controls at the end. A blocked shortcut
    // should lead directly to the same pack's Restore or Resume action.
    let recovery = |c: &Capability| {
        matches!(c.kind.as_str(), "battery_full" | "battery_pause")
            && c.readable
            && c.current == true
    };
    let active: Vec<_> = channels
        .iter()
        .filter_map(|&cap| recovery(cap).then_some(cap.device.as_str()))
        .collect();
    channels.sort_by_key(|cap| {
        let slot = s.batteries.iter().position(|b| b.id == cap.device);
        (
            !Control::supports(&cap.kind),
            cap.device != target,
            !active.contains(&cap.device.as_str()),
            slot.unwrap_or(usize::MAX),
            !recovery(cap),
            match cap.kind.as_str() {
                "battery_charge_limit" => 0,
                "battery_charge_threshold" => 1,
                "battery_pause" => 2,
                "battery_full" => 3,
                _ => 4,
            },
        )
    });
}

pub(super) fn full_detail(ui: &Flyout, s: &Snapshot, cap: &Capability) -> String {
    charge_restore(ui, s, cap).unwrap_or_else(|| {
        let hint = match (cap.controller.as_str(), cap.status) {
            ("Lenovo PM Device", Status::Available) => "windows_full_tip",
            ("thinkpad_acpi", Status::Available) => "charge_ttl",
            ("asus-wmi", Status::Available) => "rog_full_tip",
            _ => &cap.condition,
        };
        ui.global::<Words>().invoke_title(hint.into()).to_string()
    })
}

fn charge_restore(ui: &Flyout, s: &Snapshot, cap: &Capability) -> Option<String> {
    let restore = cap.charge_restore.as_ref()?;
    if cap.status != Status::Available
        || cap.current != true
        || !cap.readable
        || !cap.verified
        || cap.source != "service"
    {
        return None;
    }
    let title = |key: &str| ui.global::<Words>().invoke_title(key.into());
    let previous = match restore.start {
        Some(low) => format!("{low} – {}%", restore.end),
        None => format!("{}%", restore.end),
    };
    let full = s.batteries.iter().any(|pack| {
        pack.id == cap.device
            && (pack.status.eq_ignore_ascii_case("full") || pack.percent == Some(100.))
    });
    let due = match restore.deadline_ms {
        None => title("charge_stopped").to_string(),
        Some(deadline) if full || deadline <= s.timestamp => title("charge_due").to_string(),
        Some(deadline) => {
            let local = local_time(deadline)?;
            let same_day =
                local_time(s.timestamp).is_some_and(|now| now.date_naive() == local.date_naive());
            let time = local.format(if same_day { "%H:%M" } else { "%m-%d %H:%M" });
            format!("{} {time}", title("charge_restore"))
        }
    };
    let mut message = format!("{} {previous}\n{due}", title("charge_original"));
    if cap.controller == "Lenovo PM Device" && restore.deadline_ms.is_some() {
        message.push_str(&format!("\n{}", title("windows_full_tip")));
    } else if cap.controller == "asus-wmi" {
        message.push_str(&format!("\n{}", title("cache_tip")));
    }
    Some(message)
}
