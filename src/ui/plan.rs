//! Present the service's ordered changes. The pending request stays in the
//! session, separate from localized values and device labels.
use super::{ChangePlan, Flyout, PlannedChange, Words, receipt::Setting, view};
use crate::core::{Response, Snapshot};
use serde_json::Value;
use slint::{ComponentHandle, SharedString};

pub(super) fn build(ui: &Flyout, profile: Option<&str>, response: &Response) -> ChangePlan {
    let Some(rows) = response.data.as_array() else {
        return ChangePlan::default();
    };
    let words = ui.global::<Words>();
    let label = |key: &str| words.invoke_title(key.into());
    let mut plan = ChangePlan {
        profile: profile
            .map(|name| view::automation::profile_name(name, &|key| label(key).to_string()))
            .unwrap_or_default()
            .into(),
        override_minutes: rows
            .iter()
            .find_map(|row| row["override_minutes"].as_u64())
            .map(|minutes| minutes.to_string())
            .unwrap_or_default()
            .into(),
        ..Default::default()
    };
    plan.entries = view::model(rows.iter().map(|row| {
        let mut notes = Vec::new();
        let mut entry = if row["kind"] == "gpu_switch" {
            graphics(
                row,
                &label,
                &|key| words.invoke_graphics(key.into()),
                &mut notes,
            )
        } else {
            setting(row, response.snapshot.as_ref(), &label)
        };
        entry.unchanged = profile.is_some() && profile_match(row);
        append_notes(row, &label, &mut notes);
        entry.note = notes.join("\n").into();
        record_impact(&mut plan, row, entry.unchanged);
        entry
    }));
    plan
}

fn record_impact(plan: &mut ChangePlan, row: &Value, unchanged: bool) {
    plan.unchanged += i32::from(unchanged);
    plan.display_change |= !unchanged && row["kind"] == "display_refresh_rate";
    plan.may_restart |= row["reboot"] == true || row["kind"] == "firmware";
}

// The batch writer skips matching raw values. A GPU policy can change even
// when its target is already active, and commands have no reliable readback.
fn profile_match(row: &Value) -> bool {
    row["status"] == "preview"
        && row["kind"] != "gpu_switch"
        && row["kind"] != "firmware"
        && row["reboot"] != true
        && row["command"] != true
        && !row["previous"].is_null()
        && row["previous"] == row["desired"]
}

fn setting(
    row: &Value,
    snapshot: Option<&Snapshot>,
    label: &impl Fn(&str) -> SharedString,
) -> PlannedChange {
    let Some(setting) = Setting::from_row(row, snapshot) else {
        return PlannedChange {
            kind: "unknown".into(),
            ..Default::default()
        };
    };
    let (kind, device) = setting.labels();
    PlannedChange {
        kind: kind.into(),
        device: device.into(),
        previous: if row["command"] == true || row["previous"].is_null() {
            SharedString::default()
        } else {
            setting.localized(&row["previous"], label)
        },
        requested: setting.localized(&row["desired"], label),
        ..Default::default()
    }
}

fn graphics(
    row: &Value,
    label: &impl Fn(&str) -> SharedString,
    graphics: &impl Fn(&str) -> SharedString,
    notes: &mut Vec<String>,
) -> PlannedChange {
    let display = |key: &str| {
        if row["gpu_firmware"] == true {
            label(key)
        } else {
            graphics(key)
        }
    };
    let mode = |key: &str| display(row[key].as_str().unwrap_or("unknown"));
    // Optimized is a policy, not a display route. Compare the two physical
    // routes and describe the policy separately, just as the receipt does.
    if let Some(previous) = row["policy"].as_str() {
        let next = if row["desired"] == "auto" {
            "auto"
        } else {
            "manual"
        };
        if previous != next {
            notes.push(format!(
                "{}    {} → {}",
                label("gpu_policy"),
                display(previous),
                display(next)
            ));
        } else if next == "auto" {
            notes.push(format!("{}    {}", label("gpu_policy"), display(next)));
        }
    }
    if row["desired"] == "auto" {
        notes.push(label("gpu_auto").to_string());
    }
    if row["reboot"] == true && row["status"] == "preview" {
        notes.push(label("gpu_restart").to_string());
    }
    PlannedChange {
        kind: "gpu_switch".into(),
        previous: mode("previous"),
        requested: mode("target"),
        ..Default::default()
    }
}

fn append_notes(row: &Value, label: &impl Fn(&str) -> SharedString, notes: &mut Vec<String>) {
    if let Some([start, end]) = row["thresholds"].as_array().map(Vec::as_slice) {
        notes.push(format!(
            "{}    {start} – {end}%",
            label("battery_charge_threshold")
        ));
    }
    if let Some(limit) = row["thresholds"].as_u64() {
        notes.push(format!("{}    {limit}%", label("battery_charge_limit")));
    }
    if row["command"] == true
        && view::capability_page(row["kind"].as_str().unwrap_or_default()) != "light"
    {
        notes.push(label("command_tip").to_string());
        if row["kind"] == "thermal_profile" {
            notes.push(label("thermal_tip").to_string());
        }
    }
    if row["kind"] == "fan_mode" && row["desired"] == "custom" {
        notes.push(label("fan_custom_tip").to_string());
    }
    if row["driver_cached"] == true {
        notes.push(label("cache_tip").to_string());
    }
    if let Some(points) = row["pwm_points"].as_array() {
        let list = points
            .iter()
            .map(|point| {
                format!(
                    "{}°  {} → {}",
                    point["temperature_celsius"], point["previous"], point["desired"]
                )
            })
            .collect::<Vec<_>>()
            .join("   ·   ");
        notes.push(format!("PWM    {list}"));
    }
    if let Some(hint) = row["confirmation"].as_str().filter(|hint| !hint.is_empty()) {
        notes.push(label(hint).to_string());
    }
    if row["save_all_bios"] == true {
        notes.push(label("bios_warning").to_string());
    }
    if row["kind"] == "trackpoint_scroll" {
        notes.push(label("kwin_persistence").to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_equal_readable_profile_values_can_use_the_compact_row() {
        let row = json!({
            "kind":"battery_charge_threshold", "status":"preview",
            "previous":[40,80], "desired":[40,80]
        });
        assert!(profile_match(&row));
        for (key, value) in [
            ("previous", json!([45, 80])),
            ("command", json!(true)),
            ("reboot", json!(true)),
            ("kind", json!("firmware")),
        ] {
            let mut other = row.clone();
            other[key] = value;
            assert!(!profile_match(&other), "{key}");
        }
        assert!(!profile_match(&json!({
            "kind":"gpu_switch", "status":"preview", "policy":"auto",
            "previous":"hybrid", "desired":"hybrid"
        })));
        assert!(!profile_match(&json!({
            "kind":"keyboard_backlight", "status":"preview", "previous":null, "desired":null
        })));
    }

    #[test]
    fn motherboard_light_preview_keeps_the_scope_without_inventing_a_reading() {
        let row = json!({
            "kind":"rgb_color", "device":"motherboard", "status":"preview", "command":true,
            "manual_only":true, "previous":null, "desired":"#123456", "confirmation":"All zones"
        });
        let entry = setting(&row, None, &|key| key.into());
        assert!(entry.previous.is_empty());
        assert_eq!(entry.requested, "#123456");
        let mut notes = Vec::new();
        append_notes(&row, &|key| key.into(), &mut notes);
        assert_eq!(notes, ["All zones"]);
    }

    #[test]
    fn preview_separates_write_only_commands_from_readable_transitions() {
        let command = json!({
            "kind":"battery_charge_limit", "device":"battery-1234567890abcdef",
            "manual_only":true, "command":true, "previous": 50, "desired":80, "unit":"%"
        });
        let entry = setting(&command, None, &|key| key.into());
        assert_eq!(entry.kind, "battery_charge_limit");
        assert_eq!(entry.device, "battery");
        assert!(entry.previous.is_empty());
        assert_eq!(entry.requested, "80%");
        let limit = json!({
            "kind":"cpu_power_limit", "device":"ppt_pl1_spl", "previous":30, "desired":40,
            "manual_only":true, "unit":"W"
        });
        let entry = setting(&limit, None, &|key| key.into());
        assert_eq!(entry.kind, "ppt_pl1_spl");
        assert!(entry.device.is_empty());
        assert_eq!(entry.previous, "30 W");
        assert_eq!(entry.requested, "40 W");
    }

    #[test]
    fn refresh_and_restart_warnings_are_distinct_and_survive_later_rows() {
        let mut plan = ChangePlan::default();
        let light = json!({"kind":"keyboard_backlight", "manual_only":true, "command":true});
        let screen = json!({"kind":"display_refresh_rate"});
        record_impact(&mut plan, &light, false);
        record_impact(&mut plan, &screen, true);
        assert!(!plan.display_change && !plan.may_restart);
        record_impact(&mut plan, &screen, false);
        assert!(plan.display_change && !plan.may_restart);
        for row in [json!({"kind":"firmware"}), json!({"reboot":true})] {
            let mut combined = plan.clone();
            record_impact(&mut combined, &row, false);
            record_impact(&mut combined, &light, false);
            assert!(combined.may_restart && combined.display_change);
        }
    }
}
