//! Present the effective policy, including temporary overrides, in both menus.
use super::{Action, Row, Snapshot, choice, model, row};
use crate::core::{
    AutomationStatus,
    policy::{Rule, Trigger},
    profile::BUILTINS,
};

fn usable(status: &AutomationStatus) -> bool {
    status.rule_details.iter().any(|entry| {
        !entry.rule.disabled && status.automatic_profiles.contains(&entry.rule.profile)
    })
}

pub(super) fn pause_action(status: &AutomationStatus) -> Option<&'static str> {
    if !status.enabled {
        None
    } else if status.paused || status.override_until.is_some() {
        usable(status).then_some("resume")
    } else {
        Some("pause")
    }
}

pub(crate) fn profile_name(name: &str, title: &impl Fn(&str) -> String) -> String {
    if BUILTINS.contains(&name) {
        title(name)
    } else {
        name.to_owned()
    }
}

pub(crate) fn describe(rule: &Rule, title: &impl Fn(&str) -> String) -> String {
    let (event, unit) = match rule.event {
        Trigger::AcConnected => ("plugged_in", ""),
        Trigger::AcDisconnected => ("unplugged", ""),
        Trigger::BatteryBelow => ("battery_below", "%"),
        Trigger::CpuAbove => ("cpu_above", "°C"),
    };
    let mut condition = title(event);
    if !unit.is_empty()
        && let (Some(threshold), Some(reset)) = (rule.threshold, rule.restore_threshold)
    {
        condition.push_str(&format!(
            " {threshold}{unit} · {} {reset}{unit}",
            title("reset_at")
        ));
    }
    let profile = profile_name(&rule.profile, title);
    let mut description = format!("{condition} → {profile}");
    let mut separator = "\n";
    for (key, value) in [
        ("hold_for", rule.duration_ms),
        ("cooldown", rule.cooldown_ms),
    ] {
        if let Some(ms) = value {
            description.push_str(&format!(
                "{separator}{} {}s",
                title(key),
                ms as f64 / 1000.0
            ));
            separator = " · ";
        }
    }
    description
}

pub(super) fn rows(s: &Snapshot, title: &impl Fn(&str) -> String) -> Vec<Row> {
    let a = &s.automation;
    let editable = a.config_revision != 0 && a.config_error.is_none();
    let status = if !a.enabled {
        "disabled"
    } else if a.paused {
        "paused"
    } else if a.override_until.is_some() {
        "manual_override"
    } else if !usable(a) {
        "unavailable"
    } else {
        "enabled"
    };
    let detail = if let Some(reason) = &a.config_error {
        title(reason)
    } else if a.config_revision == 0 {
        title("rule_service_update")
    } else if !a.rule_details.is_empty() && a.rule_details.iter().all(|entry| entry.rule.disabled) {
        title("Enable a rule before enabling automation")
    } else if a.enabled
        && let Some(until) = a.override_until
    {
        let seconds = until.saturating_sub(s.timestamp).div_ceil(1000);
        format!(
            "{} {:02}:{:02}",
            title("resume_in"),
            seconds / 60,
            seconds % 60
        )
    } else {
        a.active_rule.clone().unwrap_or_default()
    };
    let mut first = row("automation", &detail, status);
    let toggle = if editable && (a.enabled || usable(a)) {
        Some(if a.enabled { "disable" } else { "enable" })
    } else {
        None
    };
    first.choices = model(toggle.into_iter().chain(pause_action(a)).map(|command| {
        choice(
            command,
            Action::Automation {
                command: command.to_owned(),
            },
            false,
        )
    }));
    let mut result = vec![first];
    let add = |previous: Option<String>, rule: Rule| {
        let key = if previous.is_some() {
            "edit_rule"
        } else {
            "create_rule"
        };
        choice(
            key,
            Action::RuleSave {
                previous,
                rule,
                revision: a.config_revision,
            },
            false,
        )
    };
    if editable {
        let mut create = row("rules", "", &a.rules.len().to_string());
        if let Some(profile) = a.automatic_profiles.first() {
            create.choices = model([add(
                None,
                Rule {
                    name: String::new(),
                    disabled: false,
                    event: Trigger::AcConnected,
                    profile: profile.clone(),
                    threshold: None,
                    restore_threshold: None,
                    duration_ms: None,
                    cooldown_ms: None,
                },
            )]);
            if a.rules.is_empty() {
                create.detail = title("rule_hint").into();
            }
        } else {
            create.detail = title("no_automatic_profiles").into();
        }
        result.push(create);
    }
    for entry in &a.rule_details {
        let rule = &entry.rule;
        let mut item = row(&rule.name, &describe(rule, title), "");
        item.literal_name = true;
        if rule.disabled {
            item.value = "disabled".into();
        } else if let Some(error) = &entry.error {
            item.detail = format!("{}\n{}", item.detail, title(error)).into();
            item.status = "error".into();
        } else if a.active_rule.as_ref() == Some(&rule.name) {
            item.value = "active".into();
        }
        if editable {
            // Keep editing available to disarm a blocked rule, even when
            // every automatic profile currently needs missing hardware.
            item.choices = model([
                add(Some(rule.name.clone()), rule.clone()),
                choice(
                    "delete",
                    Action::RuleDelete {
                        name: rule.name.clone(),
                        revision: a.config_revision,
                    },
                    false,
                ),
            ]);
        }
        result.push(item);
    }
    if a.rule_details.is_empty() {
        // Older services only advertise rule names, without an edit revision.
        result.extend(a.rules.iter().map(|rule| Row {
            literal_value: true,
            ..row("rules", "", rule)
        }));
    }
    result.extend(s.history.iter().rev().map(|h| row("history", "", h)));
    result
}
