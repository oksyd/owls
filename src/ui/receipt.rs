//! Keep a short history of manual results for this device in memory.
//! It holds no requests, snapshots or approvals that could repeat a write.
use super::{ChangeLine, ChangeReport, Flyout, ResultLinks, Target, directory, view};
use crate::core::{Action, Capability, Outcome, Response, Snapshot};
use serde_json::Value;
use slint::{Model, ModelRc, SharedString};
use std::borrow::Cow;

const HISTORY_LIMIT: usize = 10;

impl ChangeReport {
    pub(super) fn needs_attention(&self, response: &Response) -> bool {
        // A lighting command is immediately visible. Acknowledge it in the
        // header without treating the requested level as a hardware reading.
        match response.outcome() {
            Outcome::AcceptedWithoutReadback => {
                !self.message.is_empty()
                    || self.entries.row_count() != 1
                    || !self.entries.row_data(0).is_some_and(|line| {
                        line.status == "command_sent"
                            && line.error.is_empty()
                            && view::capability_page(&line.target.kind) == "light"
                    })
            }
            Outcome::Verified => !response.success || self.status == "changed_review",
            _ => true,
        }
    }
}

// History holds the original address, never an operation. Only make a
// link when the same control is still present in the live directory.
pub(super) fn destinations(ui: &Flyout, state: &Snapshot, pages: &[&str]) {
    let next = state
        .capabilities
        .iter()
        .filter(|cap| directory::destination(cap, pages).is_some())
        .map(|cap| Target {
            kind: cap.kind.as_str().into(),
            device: cap.device.as_str().into(),
        });
    let current = ui.get_control_targets();
    if !current.iter().eq(next.clone()) {
        ui.set_control_targets(view::model(next));
    }
}

// Assign contiguous Tab positions to the available controls in the
// currently visible (possibly filtered) report, skipping removed devices.
pub(super) fn links(lines: ModelRc<ChangeLine>, live: ModelRc<Target>) -> ResultLinks {
    let mut count = 0;
    let indices = view::model(lines.iter().map(|line| {
        // A receipt carries no provider handle. If two current endpoints
        // claim its address, there is no unique control to reopen.
        let mut matches = live.iter().filter(|target| target == &line.target);
        if matches.next().is_some() && matches.next().is_none() {
            let index = count;
            count += 1;
            index
        } else {
            -1
        }
    }));
    ResultLinks { indices, count }
}

pub(super) fn record(ui: &Flyout, report: ChangeReport) {
    let recent = ui.get_changes();
    ui.set_changes(view::model(
        std::iter::once(report)
            .chain(recent.iter())
            .take(HISTORY_LIMIT),
    ));
}

/// Both the preview and the receipt use the same label keys. Keep the
/// protocol identities in the request, outside the localized display text.
pub(super) struct Setting<'a> {
    kind: &'a str,
    address: &'a str,
    device: Cow<'a, str>,
    unit: &'a str,
    cap: Option<&'a Capability>,
}

impl<'a> Setting<'a> {
    pub(super) fn new(
        kind: &'a str,
        device: &'a str,
        unit: &'a str,
        snapshot: Option<&'a Snapshot>,
    ) -> Self {
        let cap = snapshot.and_then(|s| {
            s.capabilities.iter().find(|cap| {
                cap.kind == kind
                    && (cap.device == device || device.is_empty() && view::windows_power_plan(cap))
            })
        });
        Self {
            kind,
            address: cap.map_or(device, |c| c.device.as_str()),
            device: view::device_key(snapshot, device),
            unit,
            cap,
        }
    }

    pub(super) fn from_row(row: &'a Value, snapshot: Option<&'a Snapshot>) -> Option<Self> {
        Some(Self::new(
            row["kind"].as_str()?,
            row["device"].as_str().unwrap_or_default(),
            row["unit"].as_str().unwrap_or_default(),
            snapshot,
        ))
    }

    pub(super) fn labels(&self) -> (&str, &str) {
        match (self.kind, self.device.as_ref()) {
            ("performance_profile", _) if self.cap.is_some_and(view::windows_power_plan) => {
                ("windows.power_scheme", "")
            }
            ("cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target", device)
                if device.starts_with("ppt_") || device.starts_with("nv_") =>
            {
                (device, "")
            }
            (_, "system")
            | ("keyboard_backlight", "keyboard")
            | ("keyboard_thinklight", "thinklight")
            | ("cpu_boost", "cpu")
            | (_, "trackpoint" | "touchpad") => (self.kind, ""),
            (_, "motherboard") => (self.kind, "board"),
            other => other,
        }
    }

    pub(super) fn literal(&self, value: &Value) -> bool {
        self.cap.is_some_and(|cap| view::named_plan(cap, value))
            || self.kind == "fan_curve" && value.as_str().is_some_and(view::custom_curve)
    }

    pub(super) fn reading(&self, value: &Value) -> SharedString {
        if value.is_null() {
            return SharedString::default();
        }
        if let Some(cap) = self.cap.filter(|c| view::windows_power_plan(c)) {
            return view::control_label(cap, value).into();
        }
        if let Some(label) = self.cap.and_then(|cap| view::backlight_label(cap, value)) {
            return label.into();
        }
        if value.is_number() && !self.unit.is_empty() {
            let space = if self.unit == "%" { "" } else { " " };
            return format!("{value}{space}{}", self.unit).into();
        }
        view::control_text(self.kind, value).into()
    }

    pub(super) fn localized(
        &self,
        value: &Value,
        title: &impl Fn(&str) -> SharedString,
    ) -> SharedString {
        let reading = self.reading(value);
        if self.literal(value) {
            reading
        } else {
            title(&reading)
        }
    }

    fn requested(&self, value: &Value) -> ChangeLine {
        let (kind, device) = self.labels();
        ChangeLine {
            target: Target {
                kind: self.kind.into(),
                device: self.address.into(),
            },
            kind: kind.into(),
            device: device.into(),
            requested: self.reading(value),
            requested_literal: self.literal(value),
            ..Default::default()
        }
    }
}

fn line(row: &Value, outcome: Outcome, snapshot: Option<&Snapshot>) -> Option<ChangeLine> {
    let setting = Setting::from_row(row, snapshot)?;
    let kind = setting.kind;
    let actual = &row["actual"];
    let actual = if actual.is_object() {
        &actual["current"]
    } else {
        actual
    };
    let frequency = row["actual_hz"]
        .as_f64()
        .filter(|_| kind == "display_refresh_rate");
    let command = row["command"] == true;
    let status = match row["status"].as_str() {
        Some("unverified" | "verified" | "unchanged" | "driver_readback")
            if row["outcome"] == "accepted_without_readback"
                || outcome == Outcome::AcceptedWithoutReadback && command =>
        {
            "command_sent"
        }
        Some("verified" | "unchanged" | "driver_readback")
            if command || actual.is_null() && frequency.is_none() =>
        {
            "unverified"
        }
        Some("verified") if row["driver_cached"] == true => "driver_readback",
        Some("preview") | None => "unverified",
        Some(s) => s,
    };
    let no_reading = command || matches!(status, "command_sent" | "skipped");
    let reported = if no_reading {
        SharedString::default()
    } else if let Some(hz) = frequency {
        format!("{hz:.2} Hz").into()
    } else {
        setting.reading(actual)
    };
    let previous = if no_reading {
        &Value::Null
    } else {
        &row["previous"]
    };
    Some(ChangeLine {
        previous: setting.reading(previous),
        previous_literal: setting.literal(previous),
        graphics: kind == "gpu_switch" && row["gpu_firmware"] != true,
        reported,
        reported_literal: setting.literal(actual),
        status: status.into(),
        error: row["error"].as_str().unwrap_or_default().into(),
        ..setting.requested(&row["desired"])
    })
}

// The service stops Optimized before attempting a manual switch. Its policy
// can therefore change even when the driver fails to change the route.
fn policy_change(
    action: &Action,
    reply: &Response,
    entry: &ChangeLine,
) -> Option<(&'static str, &'static str)> {
    let (Action::Set { change }, [row]) = (action, reply.data.as_array()?.as_slice()) else {
        return None;
    };
    if change.kind != "gpu_switch"
        || change.device.as_deref()? != row["device"].as_str()?
        || row["desired"] != change.value
    {
        return None;
    }
    let verified = reply.success
        && reply.outcome() == Outcome::Verified
        && entry.status == "verified"
        && entry.error.is_empty()
        && row["reboot"] != true
        && row["target"] == row["actual"];
    let failed = !reply.success
        && matches!(
            reply.outcome(),
            Outcome::Failed | Outcome::Uncertain | Outcome::Blocked
        )
        && matches!(row["status"].as_str(), Some("failed" | "unverified"));
    let policy = reply
        .snapshot
        .as_ref()?
        .capabilities
        .iter()
        .find(|cap| cap.kind == "gpu_policy" && cap.readable && cap.verified)?;
    match (
        row["policy"].as_str()?,
        policy.current.as_str()?,
        change.value.as_str()?,
        row["target"].as_str()?,
    ) {
        ("manual", "auto", "auto", "eco" | "hybrid") if verified => Some(("manual", "auto")),
        ("auto", "manual", mode, route @ ("eco" | "hybrid" | "discrete"))
            if mode == route && (verified || failed) =>
        {
            Some(("auto", "manual"))
        }
        _ => None,
    }
}

pub(super) fn report(action: &Action, response: &Response) -> ChangeReport {
    let outcome = response.outcome();
    let mut entries: Vec<_> = response
        .data
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| line(row, outcome, response.snapshot.as_ref()))
        .collect();
    if let [entry] = entries.as_mut_slice()
        && entry.graphics
        && let Some((previous, current)) = policy_change(action, response, entry)
    {
        entry.previous_policy = previous.into();
        entry.policy = current.into();
    }
    if entries.is_empty()
        && let Action::Set { change } | Action::FirmwareGraphics { change } = action
    {
        let setting = Setting::new(
            &change.kind,
            change.device.as_deref().unwrap_or_default(),
            "",
            response.snapshot.as_ref(),
        );
        entries.push(ChangeLine {
            graphics: change.kind == "gpu_switch" && matches!(action, Action::Set { .. }),
            status: if outcome == Outcome::AcceptedWithoutReadback {
                "command_sent".into()
            } else {
                SharedString::default()
            },
            ..setting.requested(&change.value)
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
                        "verified" | "unchanged" | "driver_readback"
                    )
                }) =>
        {
            "changed_review"
        }
        Outcome::Verified if entries.iter().any(|r| r.status == "driver_readback") => {
            "driver_readback"
        }
        Outcome::Verified if entries.iter().all(|r| r.status == "unchanged") => "unchanged",
        Outcome::Verified => "verified",
    };
    let message = if response.success
        || entries.iter().any(|r| r.error == response.message)
        || outcome == Outcome::AcceptedWithoutReadback
            && response.message == "Request accepted. Hardware readback unavailable."
    {
        SharedString::default()
    } else {
        response.message.as_str().into()
    };
    let profile = match action {
        Action::ProfileApply { name } => name.as_str(),
        _ => "",
    };
    ChangeReport {
        status: status.into(),
        timestamp: response
            .snapshot
            .as_ref()
            .and_then(|s| view::local_time(s.timestamp))
            .map(|time| time.format("%m-%d %H:%M:%S").to_string().into())
            .unwrap_or_default(),
        message,
        profile: profile.into(),
        builtin: crate::core::profile::BUILTINS.contains(&profile),
        issues: view::model(
            entries
                .iter()
                .filter(|line| {
                    !line.error.is_empty()
                        || matches!(
                            line.status.as_str(),
                            "failed" | "restore_failed" | "unverified"
                        )
                })
                .cloned(),
        ),
        entries: view::model(entries),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_and_ambiguous_receipt_links_leave_no_holes_in_tab_order() {
        let panel = |device: &str| Target {
            kind: "display_brightness".into(),
            device: device.into(),
        };
        let lines = view::model(
            ["internal", "gone", "shared", "external"].map(|id| ChangeLine {
                target: panel(id),
                ..Default::default()
            }),
        );
        let live = view::model(["shared", "external", "shared", "internal"].map(panel));
        let links = links(lines, live);
        assert_eq!(links.count, 2);
        assert_eq!(links.indices.iter().collect::<Vec<_>>(), [0, -1, -1, 1]);
    }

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
    fn graphics_history_distinguishes_a_policy_change_from_the_active_route() {
        let mut reply = Response::new(0, "Verified");
        reply.data = json!([{"kind":"gpu_switch","device":"system","status":"verified",
            "previous":"hybrid","policy":"auto","desired":"hybrid","target":"hybrid","actual":"hybrid"}]);
        reply.snapshot = Some(Snapshot {
            capabilities: vec![Capability {
                kind: "gpu_policy".into(),
                current: json!("manual"),
                readable: true,
                verified: true,
                ..Default::default()
            }],
            ..Default::default()
        });
        let history = |reply: &Response| {
            let action = Action::Set {
                change: crate::core::Change {
                    kind: "gpu_switch".into(),
                    device: Some("system".into()),
                    value: reply.data[0]["desired"].clone(),
                },
            };
            report(&action, reply).entries.row_data(0).unwrap()
        };
        let line = history(&reply);
        assert_eq!(line.previous, line.reported);
        assert_eq!(line.previous_policy, "auto");
        assert_eq!(line.policy, "manual");

        reply.snapshot.as_mut().unwrap().capabilities[0].current = json!("auto");
        assert!(history(&reply).policy.is_empty());
        reply.data[0]["policy"] = json!("manual");
        reply.data[0]["desired"] = json!("auto");
        reply.data[0]["previous"] = json!("eco");
        let line = history(&reply);
        assert_eq!(line.previous_policy, "manual");
        assert_eq!(line.policy, "auto");
        assert_eq!(line.reported, "hybrid");
        for (key, value) in [
            ("actual", json!("eco")),
            ("gpu_firmware", json!(true)),
            ("reboot", json!(true)),
            ("status", json!("pending_reboot")),
            ("status", json!("failed")),
        ] {
            let mut invalid = reply.clone();
            invalid.data[0][key] = value;
            assert!(history(&invalid).policy.is_empty(), "{key}");
        }
        reply.success = false;
        assert!(history(&reply).policy.is_empty());
        reply.success = true;
        reply.snapshot = None;
        assert!(history(&reply).policy.is_empty());
    }

    #[test]
    fn failed_manual_switch_keeps_the_verified_policy_change_and_the_actual_route() {
        let action = Action::Set {
            change: crate::core::Change {
                kind: "gpu_switch".into(),
                device: Some("system".into()),
                value: json!("eco"),
            },
        };
        let mut reply = Response::new(12, "GPU mode readback mismatch");
        reply.data = json!([{
            "kind":"gpu_switch","device":"system","status":"unverified","error":reply.message,
            "previous":"hybrid","policy":"auto","desired":"eco","target":"eco","actual":"hybrid"
        }]);
        reply.snapshot = Some(Snapshot {
            capabilities: vec![Capability {
                kind: "gpu_policy".into(),
                current: json!("manual"),
                readable: true,
                verified: true,
                ..Default::default()
            }],
            ..Default::default()
        });
        let receipt = report(&action, &reply);
        assert!(receipt.needs_attention(&reply));
        let item = receipt.entries.row_data(0).unwrap();
        assert_eq!(item.previous_policy, "auto");
        assert_eq!(item.policy, "manual");
        assert_eq!(item.requested, "eco");
        assert_eq!(item.reported, "hybrid");
        assert_eq!(item.status, "unverified");
        assert_eq!(item.error, reply.message);

        let policy = |reply: &Response| report(&action, reply).entries.row_data(0).unwrap().policy;
        for (key, value) in [
            ("device", json!("other")),
            ("target", json!("hybrid")),
            ("desired", json!("hybrid")),
            ("gpu_firmware", json!(true)),
            ("status", json!("preview")),
            ("policy", json!("manual")),
        ] {
            let mut invalid = reply.clone();
            invalid.data[0][key] = value;
            assert!(policy(&invalid).is_empty(), "{key}");
        }
        reply.code = 5;
        reply.data[0]["status"] = json!("failed");
        assert_eq!(policy(&reply), "manual");
        reply.snapshot.as_mut().unwrap().capabilities[0].verified = false;
        assert!(policy(&reply).is_empty());
        reply.snapshot = None;
        assert!(policy(&reply).is_empty());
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
        let untrusted = result(
            Outcome::Verified,
            json!({
                "kind":"rgb_color","status":"verified","command":true,
                "desired":"#123456","actual":"#123456"
            }),
        );
        assert_eq!(untrusted.status, "changed_review");
        let item = untrusted.entries.row_data(0).unwrap();
        assert!(item.reported.is_empty());
        for status in [
            "preview",
            "verified",
            "unverified",
            "unchanged",
            "driver_readback",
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
    fn command_receipt_shows_one_acknowledgement_and_the_selected_level() {
        let mut reply = Response::new(12, "Request accepted. Hardware readback unavailable.");
        reply.outcome = Some(Outcome::AcceptedWithoutReadback);
        reply.data = json!([{
            "kind":"keyboard_backlight","device":"keyboard",
            "command":true,"status":"unverified","desired":2
        }]);
        reply.snapshot = Some(Snapshot {
            capabilities: vec![Capability {
                kind: "keyboard_backlight".into(),
                device: "keyboard".into(),
                min: Some(0),
                max: Some(3),
                step: Some(1),
                ..Default::default()
            }],
            ..Default::default()
        });
        let action = Action::Set {
            change: crate::core::Change {
                kind: "keyboard_backlight".into(),
                device: Some("keyboard".into()),
                value: json!(2),
            },
        };
        let receipt = report(&action, &reply);
        assert!(receipt.message.is_empty());
        assert!(!receipt.needs_attention(&reply));
        let item = receipt.entries.row_data(0).unwrap();
        assert!(item.device.is_empty());
        assert_eq!(item.requested, "backlight_mid");
        assert_eq!(item.status, "command_sent");
        reply.message = "Specific driver notice".into();
        assert_eq!(report(&action, &reply).message, reply.message);
        assert!(report(&action, &reply).needs_attention(&reply));
        reply.message.clear();
        reply.data[0]["error"] = json!("Write failed");
        assert!(report(&action, &reply).needs_attention(&reply));
        reply.data[0]["error"] = Value::Null;
        reply.outcome = None;
        assert!(report(&action, &reply).needs_attention(&reply));
    }

    #[test]
    fn custom_fan_names_are_literal_even_when_they_match_translation_keys() {
        let receipt = result(
            Outcome::Verified,
            json!({
                "kind":"fan_curve", "status":"verified", "desired":"quiet", "actual":"quiet"
            }),
        );
        let line = receipt.entries.row_data(0).unwrap();
        assert!(line.requested_literal && line.reported_literal);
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
    fn cached_observations_retain_their_source() {
        let report = result(
            Outcome::Verified,
            json!({
                "kind":"cpu_power_limit","driver_cached":true,"unit":"W","desired":30,"actual":30,"status":"verified"
            }),
        );
        assert_eq!(report.status, "driver_readback");
        assert_eq!(report.entries.row_data(0).unwrap().reported, "30 W");
    }

    #[test]
    fn motherboard_lighting_shows_only_the_requested_effect_as_sent() {
        let mut reply = Response::new(12, "Request accepted. Hardware readback unavailable.");
        reply.outcome = Some(Outcome::AcceptedWithoutReadback);
        reply.data = json!([{
            "kind":"rgb_effect", "device":"motherboard", "desired":"flashing",
            "previous":null, "command":true, "manual_only":true,
            "status":"unverified", "outcome":"accepted_without_readback"
        }]);
        let action = Action::Set {
            change: crate::core::Change {
                kind: "rgb_effect".into(),
                device: Some("motherboard".into()),
                value: json!("flashing"),
            },
        };
        let receipt = report(&action, &reply);
        assert_eq!(receipt.status, "command_sent");
        assert!(!receipt.needs_attention(&reply));
        let line = receipt.entries.row_data(0).unwrap();
        assert_eq!(line.target.device, "motherboard");
        assert_eq!(line.requested, "flashing");
        assert!(line.previous.is_empty() && line.reported.is_empty());
    }
}
