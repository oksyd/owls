//! Render the service's actual plan. Only a matching preview may yield a
//! confirmed request, always bound to the revision that produced that plan.
use super::{
    Action, Flyout, GraphicsReview, Request, Response, Snapshot, Words, editor, flyout, profiles,
    session_change, view,
};
use crate::core::{Change, profile::Profile, safety};
use serde_json::Value;
use slint::ComponentHandle;

fn matches_change(state: &Snapshot, change: &Change, row: &Value) -> bool {
    let Ok(op) = safety::prepare_set(state, change) else {
        return false;
    };
    let cap = &op.capability;
    row["status"] == "preview"
        && row["kind"] == cap.kind
        && row["device"] == cap.device
        && row.get("previous") == Some(&cap.current)
        && row["desired"] == op.desired()
        && (!safety::manual_only(&op) || row["manual_only"] == true)
}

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
        if !matches_change(state, &change, row) {
            return false;
        }
    }
    true
}

pub(super) fn verify(request: &Request, response: &Response) -> Result<(), &'static str> {
    const STALE: &str = "Settings changed after preview. Review the current values.";
    let Some(state) = &response.snapshot else {
        return Err(STALE);
    };
    let data = &response.data;
    let ok = match &request.action {
        Action::Set { change } if change.kind == "gpu_switch" => {
            return safety::valid_gpu_preview(request, response)
                .then_some(())
                .ok_or("gpu_preview_failed");
        }
        Action::Set { change } if change.kind == "display_refresh_rate" && !state.simulated => {
            return safety::valid_refresh_preview(request, response)
                .then_some(())
                .ok_or("refresh_preview_failed");
        }
        Action::Set { change } => {
            matches!(data.as_array().map(Vec::as_slice), Some([row]) if matches_change(state,change,row))
        }
        Action::ProfileApply { name } => matches_profile(state, name, response),
        Action::ProfileSave { .. } => {
            return profiles::matches(request, response)
                .then_some(())
                .ok_or("profile_stale");
        }
        Action::ProfileDelete { name } => data["name"] == *name && data.get("changes").is_none(),
        Action::ProfileImport { toml } => Profile::parse(toml).is_ok_and(|profile| {
            data["name"] == profile.name
                && profile
                    .changes()
                    .is_ok_and(|changes| data["changes"] == changes.len())
        }),
        Action::RuleSave { .. } | Action::RuleDelete { .. } => {
            return editor::matches_rule(request, response)
                .then_some(())
                .ok_or("rule_preview_failed");
        }
        Action::Automation { command } => data["command"] == *command,
        Action::AlertTest => data["alert"] == "test",
        _ => false,
    };
    ok.then_some(()).ok_or(STALE)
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
    let error = if preview {
        verify(request, response).err()
    } else {
        None
    };
    let revision = response
        .snapshot
        .as_ref()
        .filter(|s| s.service != "local" || session_change(s, &request.action))
        .map(|s| s.revision);
    let confirmable = preview && revision.is_some() && error.is_none();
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
    ui.set_gpu_warning(confirmable && (gpu_change || matches!(
                response.data.as_array().map(Vec::as_slice), Some([row]) if row["kind"] == "gpu_switch"
            )));
    ui.set_graphics_review(if confirmable && gpu_change {
        graphics_route(&response.data).unwrap_or_default()
    } else {
        GraphicsReview::default()
    });
    ui.set_risky(
        confirmable
            && response.data.as_array().is_some_and(|changes| {
                changes.iter().any(|c| {
                    c["pwm_points"].is_array()
                        || c["manual_only"] == true
                        || matches!(
                            c["kind"].as_str(),
                            Some("gpu_switch" | "firmware" | "display_refresh_rate")
                        )
                })
            }),
    );
    if matches!(request.action, Action::CurveShow { .. }) {
        view::curve(ui, response.data.as_str().unwrap_or_default());
    } else {
        ui.set_curve("".into());
    }
    ui.set_preview(if matches!(request.action, Action::GpuProcesses) {
        flyout::process_list(ui, response).into()
    } else if !response.success {
        ui.global::<Words>()
            .invoke_title(response.message.as_str().into())
    } else if let Some(error) = error {
        ui.global::<Words>().invoke_title(error.into())
    } else {
        details(response, ui).into()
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
    let name = |v: &serde_json::Value| label(&view::raw(v));
    if let Some(text) = data.as_str() {
        return text.to_owned();
    }
    if let Ok(profile) =
        serde_json::from_value::<crate::core::profile::Profile>(data["profile"].clone())
    {
        return profiles::preview(ui, &profile, data);
    }
    if let Some(rule) = editor::rule_preview(response, ui) {
        return rule;
    }
    if let Some(command) = data["command"].as_str() {
        return format!("{}    →    {}", label("automation"), label(command));
    }
    if let Some(profile) = data["name"].as_str() {
        return format!(
            "{}   ·   {profile}",
            label(if data["changes"].is_number() {
                "import"
            } else {
                "delete"
            })
        );
    }
    if data["alert"] == "test" {
        return label("test").to_string();
    }
    if let Some(changes) = data
        .as_array()
        .filter(|v| !v.is_empty() && v.iter().all(|c| c["kind"].is_string()))
    {
        return changes
            .iter()
            .map(|c| {
                let mut item = if c["kind"] == "gpu_switch" {
                    let display = |key: &str| {
                        if c["gpu_firmware"] == true {
                            label(key)
                        } else {
                            ui.global::<Words>().invoke_graphics(key.into())
                        }
                    };
                    let mode = |key: &str| display(c[key].as_str().unwrap_or("unknown"));
                    let mut lines = vec![
                        format!("{}    {}", label("gpu_active"), mode("previous")),
                        format!("{}    {}", label("gpu_request"), mode("desired")),
                    ];
                    if c["target"].is_string() {
                        lines.push(format!("{}    {}", label("gpu_target"), mode("target")));
                    }
                    if c["policy"].is_string() {
                        let next = if c["desired"] == "auto" {
                            "auto"
                        } else {
                            "manual"
                        };
                        lines.push(format!(
                            "{}    {} → {}",
                            label("gpu_policy"),
                            mode("policy"),
                            display(next)
                        ));
                    }
                    if c["desired"] == "auto" {
                        lines.push(label("gpu_auto").to_string());
                    }
                    if c["reboot"] == true && c["status"] == "preview" {
                        lines.push(label("gpu_restart").to_string());
                    }
                    lines.join("\n")
                } else {
                    let kind = name(&c["kind"]);
                    let target = if matches!(c["device"].as_str(), Some("system" | "keyboard")) {
                        kind.to_string()
                    } else if c["manual_only"] == true
                        && matches!(c["unit"].as_str(), Some("W" | "°C"))
                    {
                        name(&c["device"]).to_string()
                    } else if c["pwm_points"].is_array()
                        || matches!(c["device"].as_str(), Some("internal" | "trackpoint"))
                    {
                        format!("{}  ·  {kind}", name(&c["device"]))
                    } else {
                        format!("{}  ·  {kind}", view::raw(&c["device"]))
                    };
                    let value = |v: &serde_json::Value| {
                        if v.is_number()
                            && let Some(unit) = c["unit"].as_str().filter(|u| !u.is_empty())
                        {
                            format!("{v} {unit}").into()
                        } else {
                            view::control_value(ui, c["kind"].as_str().unwrap_or_default(), v)
                        }
                    };
                    format!(
                        "{target}\n{}    →    {}",
                        value(&c["previous"]),
                        value(&c["desired"])
                    )
                };
                if let Some(warning) = crate::i18n::override_notice(c) {
                    item = format!("{warning}\n\n{item}");
                }
                if let Some([start, end]) = c["thresholds"].as_array().map(Vec::as_slice) {
                    item.push_str(&format!(
                        "\n{}    {start} – {end}%",
                        label("battery_charge_threshold")
                    ));
                }
                if let Some(limit) = c["thresholds"].as_u64() {
                    item.push_str(&format!("\n{}    {limit}%", label("battery_charge_limit")));
                }
                if c["command"] == true {
                    item.push_str(&format!("\n{}", label("command_tip")));
                    if c["kind"] == "thermal_profile" {
                        item.push_str(&format!("\n{}", label("thermal_tip")));
                    }
                }
                if c["kind"] == "fan_mode" && c["desired"] == "custom" {
                    item.push_str(&format!("\n{}", label("fan_custom_tip")));
                }
                if c["driver_cached"] == true {
                    item.push_str(&format!("\n{}", label("cache_tip")));
                }
                if let Some(points) = c["pwm_points"].as_array() {
                    let list = points
                        .iter()
                        .map(|p| {
                            format!(
                                "{}°  {} → {}",
                                p["temperature_celsius"], p["previous"], p["desired"]
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("   ·   ");
                    item.push_str(&format!("\nPWM    {list}"));
                }
                if c["software_readback"] == true {
                    if c["kind"] == "rgb_color" {
                        item.push_str(&format!(
                            "\n{}    →    {}",
                            name(&c["previous_effect"]),
                            name(&c["desired_effect"])
                        ));
                    }
                    item.push_str(&format!("\n{}", label("aura_confirmation")));
                } else if let Some(hint) = c["confirmation"].as_str() {
                    item.push_str(&format!("\n{}", label(hint)));
                }
                if c["save_all_bios"] == true {
                    item.push_str(&format!("\n{}", label("bios_warning")));
                }
                if c["kind"] == "trackpoint_scroll" {
                    item.push_str(&format!("\n{}", label("kwin_persistence")));
                }
                item
            })
            .collect::<Vec<_>>()
            .join("\n\n");
    }
    if data.is_null() {
        return label(&response.message).to_string();
    }
    serde_json::to_string_pretty(data).unwrap_or_else(|_| response.message.clone())
}

#[cfg(test)]
mod tests {
    use super::graphics_route;
    use serde_json::json;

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
