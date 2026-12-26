//! The most recent manual hardware result is kept in memory. Do not retain
//! a request, a machine snapshot, or a way to repeat the write.
use super::{ChangeLine, ChangeReport, view};
use crate::core::{Action, Outcome, Response};
use serde_json::Value;
use slint::SharedString;

fn reading(kind: &str, value: &Value, unit: &str) -> SharedString {
    if value.is_null() {
        return SharedString::default();
    }
    if value.is_number() && !unit.is_empty() && unit != "%" {
        return format!("{value} {unit}").into();
    }
    view::control_text(kind, value).into()
}

fn line(row: &Value, outcome: Outcome) -> Option<ChangeLine> {
    let kind = row["kind"].as_str()?;
    let unit = row["unit"].as_str().unwrap_or_default();
    let actual = &row["actual"];
    let actual = if actual.is_object() {
        &actual["current"]
    } else {
        actual
    };
    let frequency = row["actual_hz"]
        .as_f64()
        .filter(|_| kind == "display_refresh_rate");
    let status = match row["status"].as_str() {
        Some("verified" | "unchanged" | "driver_readback" | "software_readback")
            if actual.is_null() && frequency.is_none() =>
        {
            "unverified"
        }
        Some("verified") if row["software_readback"] == true => "software_readback",
        Some("verified") if row["driver_cached"] == true => "driver_readback",
        Some("unverified")
            if row["outcome"] == "accepted_without_readback"
                || outcome == Outcome::AcceptedWithoutReadback && row["command"] == true =>
        {
            "command_sent"
        }
        Some("preview") | None => "unverified",
        Some(s) => s,
    };
    let reported = if matches!(status, "command_sent" | "skipped") {
        SharedString::default()
    } else if let Some(hz) = frequency {
        format!("{hz:.2} Hz").into()
    } else {
        reading(kind, actual, unit)
    };
    Some(ChangeLine {
        kind: kind.into(),
        device: row["device"].as_str().unwrap_or_default().into(),
        graphics: kind == "gpu_switch" && row["gpu_firmware"] != true,
        requested: reading(kind, &row["desired"], unit),
        reported,
        effect: row["actual_effect"].as_str().unwrap_or_default().into(),
        status: status.into(),
        error: row["error"].as_str().unwrap_or_default().into(),
    })
}

pub(super) fn report(action: &Action, response: &Response) -> ChangeReport {
    let outcome = response.outcome();
    let mut entries: Vec<_> = response
        .data
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| line(row, outcome))
        .collect();
    if entries.is_empty()
        && let Action::Set { change } | Action::FirmwareGraphics { change } = action
    {
        entries.push(ChangeLine {
            kind: change.kind.as_str().into(),
            device: change.device.as_deref().unwrap_or_default().into(),
            graphics: change.kind == "gpu_switch" && matches!(action, Action::Set { .. }),
            requested: reading(&change.kind, &change.value, ""),
            ..Default::default()
        });
    }
    let status = match outcome {
        Outcome::PendingReboot => "pending_reboot",
        Outcome::AcceptedWithoutReadback => "command_sent",
        Outcome::Blocked => "blocked",
        Outcome::Failed => "failed",
        Outcome::Uncertain => "changed_review",
        Outcome::Verified
            if !response.success
                || entries.is_empty()
                || entries.iter().any(|r| {
                    !matches!(
                        r.status.as_str(),
                        "verified" | "unchanged" | "driver_readback" | "software_readback"
                    )
                }) =>
        {
            "changed_review"
        }
        Outcome::Verified if entries.iter().any(|r| r.status == "driver_readback") => {
            "driver_readback"
        }
        Outcome::Verified if entries.iter().any(|r| r.status == "software_readback") => {
            "software_readback"
        }
        Outcome::Verified if entries.iter().all(|r| r.status == "unchanged") => "unchanged",
        Outcome::Verified => "verified",
    };
    let message = if response.success || entries.iter().any(|r| r.error == response.message) {
        SharedString::default()
    } else {
        response.message.as_str().into()
    };
    ChangeReport {
        status: status.into(),
        timestamp: response
            .snapshot
            .as_ref()
            .filter(|s| s.timestamp > 0)
            .map(|s| view::time(s.timestamp).into())
            .unwrap_or_default(),
        message,
        profile: match action {
            Action::ProfileApply { name } => name.as_str().into(),
            _ => SharedString::default(),
        },
        entries: view::model(entries),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use slint::Model;

    fn result(outcome: Outcome, row: Value) -> ChangeReport {
        let mut response = Response::new(0, "OK");
        response.outcome = Some(outcome);
        response.data = json!([row]);
        report(
            &Action::ProfileApply {
                name: "Travel".into(),
            },
            &response,
        )
    }

    #[test]
    fn a_command_cannot_claim_to_have_read_its_target() {
        let report = result(
            Outcome::AcceptedWithoutReadback,
            json!({
                "kind":"keyboard_backlight","command":true,"status":"unverified","desired":3,"actual":3
            }),
        );
        assert_eq!(report.status, "command_sent");
        let item = report.entries.row_data(0).unwrap();
        assert!(item.reported.is_empty());
        assert_eq!(item.requested, "3");
        for status in [
            "preview",
            "verified",
            "unverified",
            "unchanged",
            "driver_readback",
            "software_readback",
        ] {
            let reply = result(
                Outcome::Verified,
                json!({
                    "kind":"display_brightness","desired":60,"status":status,"driver_cached":true
                }),
            );
            assert_eq!(reply.status, "changed_review");
        }
    }

    #[test]
    fn firmware_intent_is_not_a_current_reading() {
        let report = result(
            Outcome::Verified,
            json!({"kind":"firmware","status":"verified","desired":"Enabled",
                "actual":{"current":null,"pending":"Enabled"}}),
        );
        assert_eq!(report.status, "changed_review");
        assert!(report.entries.row_data(0).unwrap().reported.is_empty());
    }

    #[test]
    fn cached_and_software_observations_retain_their_source() {
        let report = result(
            Outcome::Verified,
            json!({
                "kind":"cpu_power_limit","driver_cached":true,"unit":"W","desired":30,"actual":30,"status":"verified"
            }),
        );
        assert_eq!(report.status, "driver_readback");
        assert_eq!(report.entries.row_data(0).unwrap().reported, "30 W");
        let report = result(
            Outcome::Verified,
            json!({
                "kind":"rgb_color","software_readback":true,"status":"software_readback",
                "actual_effect":"static","actual":"#123456","desired":"#123456"
            }),
        );
        assert_eq!(report.status, "software_readback");
        assert_eq!(report.entries.row_data(0).unwrap().effect, "static");
    }
}
