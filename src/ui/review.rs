//! Render the service's actual plan. Only a matching preview may yield a
//! confirmed request, always bound to the revision that produced that plan.
use super::{
    Action, Flyout, GraphicsReview, Request, Response, Snapshot, Words, editor, plan, profiles,
    session_change, view,
};
use crate::core::{Change, profile::Profile, safety};
use serde_json::Value;
use slint::ComponentHandle;

pub(super) const STALE: &str = "Settings changed after preview. Review the current values.";

fn matches_profile(state: &Snapshot, name: &str, response: &Response) -> bool {
    let Some(rows) = response.data.as_array() else {
        return false;
    };
    if !state.profiles.iter().any(|p| p == name) || rows.is_empty() {
        return false;
    }
    let mut targets = std::collections::HashSet::new();
    for row in rows {
        let (Some(kind), Some(device)) = (row["kind"].as_str(), row["device"].as_str()) else {
            return false;
        };
        if !targets.insert((kind, device)) {
            return false;
        }
        let change = Change {
            kind: kind.into(),
            device: Some(device.into()),
            value: row["desired"].clone(),
        };
        if kind == "gpu_switch" {
            return rows.len() == 1
                && safety::valid_gpu_preview(&Request::new(Action::Set { change }), response);
        }
        if !safety::matches_change_preview(state, &change, row) {
            return false;
        }
    }
    true
}

// Imports only echo a name and count. Keep the verified source for the
// review sheet without changing the request that will be confirmed.
pub(super) fn verify(
    request: &Request,
    response: &Response,
) -> Result<Option<Profile>, &'static str> {
    let Some(state) = &response.snapshot else {
        return Err(STALE);
    };
    let data = &response.data;
    let ok = match &request.action {
        Action::Set { change } if change.kind == "gpu_switch" => {
            return safety::valid_gpu_preview(request, response)
                .then_some(None)
                .ok_or("gpu_preview_failed");
        }
        Action::Set { change } if change.kind == "display_refresh_rate" && !state.simulated => {
            return safety::valid_refresh_preview(request, response)
                .then_some(None)
                .ok_or("refresh_preview_failed");
        }
        Action::Set { change } => {
            matches!(data.as_array().map(Vec::as_slice), Some([row]) if safety::matches_change_preview(state,change,row))
        }
        Action::ProfileApply { name } => matches_profile(state, name, response),
        Action::ProfileSave { .. } | Action::ProfileImport { .. } => {
            return profiles::verified(request, response)
                .map(Some)
                .ok_or("profile_stale");
        }
        Action::ProfileDelete { name } => data["name"] == *name && data.get("changes").is_none(),
        Action::RuleSave { .. } | Action::RuleDelete { .. } => {
            return editor::matches_rule(request, response)
                .then_some(None)
                .ok_or("rule_preview_failed");
        }
        Action::Automation { command } => data["command"] == *command,
        Action::AlertTest => data["alert"] == "test",
        _ => false,
    };
    ok.then_some(None).ok_or(STALE)
}

// Only shorten a verified manual transition. Policy changes, BIOS warnings
// and any additional acknowledgements need the complete service plan.
fn graphics_route(data: &Value) -> Option<GraphicsReview> {
    let [row] = data.as_array()?.as_slice() else {
        return None;
    };
    if row["policy"] != "manual"
        || row["desired"] != row["target"]
        || row["previous"] == row["target"]
        || !row.as_object()?.keys().all(|key| {
            matches!(
                key.as_str(),
                "kind"
                    | "device"
                    | "status"
                    | "previous"
                    | "desired"
                    | "target"
                    | "actual"
                    | "policy"
                    | "reboot"
                    | "gpu_firmware"
            )
        })
    {
        return None;
    }
    Some(GraphicsReview {
        previous: row["previous"].as_str()?.into(),
        target: row["target"].as_str()?.into(),
        reboot: row["reboot"].as_bool()?,
    })
}

pub(super) fn show(ui: &Flyout, request: &Request, response: &Response) -> Option<Request> {
    let gpu_change = matches!(&request.action, Action::Set {change} | Action::FirmwareGraphics {change} if change.kind=="gpu_switch");
    let preview = response.success && request.dry_run;
    let verified = if preview {
        verify(request, response)
    } else {
        Ok(None)
    };
    let revision = response
        .snapshot
        .as_ref()
        .filter(|s| s.service != "local" || session_change(s, &request.action))
        .map(|s| s.revision);
    let confirmable = preview && revision.is_some() && verified.is_ok();
    ui.set_confirmable(confirmable);
    ui.set_confirmation(
        match request.action {
            Action::ProfileSave { .. } | Action::ProfileImport { .. } | Action::RuleSave { .. } => {
                "save"
            }
            Action::ProfileDelete { .. } | Action::RuleDelete { .. } => "delete",
            _ => "",
        }
        .into(),
    );
    let gpu_warning = gpu_change
        || matches!(
            response.data.as_array().map(Vec::as_slice), Some([row]) if row["kind"] == "gpu_switch"
        );
    ui.set_gpu_warning(confirmable && gpu_warning);
    ui.set_graphics_review(if confirmable && gpu_change {
        graphics_route(&response.data).unwrap_or_default()
    } else {
        GraphicsReview::default()
    });
    if matches!(request.action, Action::CurveShow { .. }) {
        view::curve(ui, response.data.as_str().unwrap_or_default());
    } else {
        ui.set_curve("".into());
    }
    let hardware = preview && verified.is_ok() && request.action.controls_hardware();
    let plan = if hardware {
        let profile = match &request.action {
            Action::ProfileApply { name } => Some(name.as_str()),
            _ => None,
        };
        plan::build(ui, profile, response)
    } else {
        Default::default()
    };
    ui.set_risky(confirmable && (gpu_warning || plan.display_change || plan.may_restart));
    ui.set_plan(plan);
    ui.set_preview(if hardware {
        Default::default()
    } else if !response.success {
        ui.global::<Words>()
            .invoke_title(response.message.as_str().into())
    } else {
        match verified {
            Err(error) => ui.global::<Words>().invoke_title(error.into()),
            Ok(Some(profile)) => profiles::preview(ui, &profile, response).into(),
            Ok(None) => details(response, ui).into(),
        }
    });

    if !confirmable {
        return None;
    }
    let mut confirm = Request::new(request.action.clone());
    safety::firmware_graphics_request(&mut confirm, response);
    confirm.confirmed = true;
    confirm.expected_revision = revision;
    Some(confirm)
}

fn details(response: &Response, ui: &Flyout) -> String {
    let data = &response.data;
    let label = |key: &str| ui.global::<Words>().invoke_title(key.into());
    if let Some(text) = data.as_str() {
        return text.to_owned();
    }
    if let Some(rule) = editor::rule_preview(response, ui) {
        return rule;
    }
    if let Some(command) = data["command"].as_str()
        && let Some(state) = response.snapshot.as_ref()
    {
        return view::automation::command_preview(command, state, &|key| label(key).to_string());
    }
    if let Some(profile) = data["name"].as_str() {
        return format!("{}   ·   {profile}", label("delete"));
    }
    if data["alert"] == "test" {
        return label("test").to_string();
    }
    if data.is_null() {
        return label(&response.message).to_string();
    }
    serde_json::to_string_pretty(data).unwrap_or_else(|_| response.message.clone())
}

#[cfg(test)]
mod tests {
    use super::{Action, Request, Response, Snapshot, graphics_route, verify};
    use serde_json::json;

    #[test]
    fn import_review_preserves_every_submitted_target_and_rejects_stale_metadata() {
        let toml = "version=1\nname='Travel'\n[performance]\nmode='quiet'\n[battery]\ndevice='BAT1'\nstart=45\ncharge_limit=85";
        let request = Request::new(Action::ProfileImport { toml: toml.into() });
        let mut reply = Response::new(0, "Preview");
        reply.snapshot = Some(Snapshot::default());
        reply.data = json!({"name":"Travel", "changes":2});
        let profile = verify(&request, &reply).unwrap().unwrap();
        let changes = profile.changes().unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].value, "quiet");
        assert_eq!(changes[1].device.as_deref(), Some("BAT1"));
        assert_eq!(changes[1].value, json!([45, 85]));
        reply.data["changes"] = json!(1);
        assert!(verify(&request, &reply).is_err());
        reply.data = json!({"name":"Other", "changes":2});
        assert!(verify(&request, &reply).is_err());
    }

    #[test]
    fn graphics_route_preserves_reboot_and_leaves_extended_plans_intact() {
        let mut plan = json!([{
            "kind": "gpu_switch", "device": "system", "status": "preview",
            "previous": "hybrid", "actual": "hybrid", "desired": "discrete",
            "target": "discrete", "reboot": true, "policy": "manual"
        }]);
        let route = graphics_route(&plan).unwrap();
        assert_eq!(route.previous, "hybrid");
        assert_eq!(route.target, "discrete");
        assert!(route.reboot);
        for (key, value) in [
            ("policy", json!("auto")),
            ("desired", json!("auto")),
            ("save_all_bios", json!(true)),
            ("override_minutes", json!(15)),
            ("confirmation", json!("Additional instructions")),
        ] {
            let mut extended = plan.clone();
            extended[0][key] = value;
            assert!(graphics_route(&extended).is_none(), "{key}");
        }
        plan[0]["target"] = json!("eco");
        plan[0]["desired"] = json!("eco");
        plan[0]["reboot"] = json!(false);
        assert!(!graphics_route(&plan).unwrap().reboot);
    }
}
