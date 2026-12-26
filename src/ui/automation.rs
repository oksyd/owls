//! Present the effective policy, including temporary overrides, in both menus.
use super::super::AutomationSummary;
use super::{Action, Choice, Row, Snapshot, choice, model, row};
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

fn state(a: &AutomationStatus) -> &'static str {
    if !a.enabled {
        "disabled"
    } else if a.paused || a.config_error.is_some() {
        "paused"
    } else if a.override_until.is_some() {
        "manual_override"
    } else if !usable(a) {
        "unavailable"
    } else {
        "enabled"
    }
}

fn command(name: &str) -> Choice {
    choice(
        name,
        Action::Automation {
            command: name.into(),
        },
        false,
    )
}

pub(super) fn pause_action(a: &AutomationStatus) -> Option<Choice> {
    if !a.enabled || a.config_error.is_some() {
        None
    } else if a.paused || a.override_until.is_some() {
        usable(a).then(|| command("resume"))
    } else {
        Some(command("pause"))
    }
}

pub(super) fn summary(s: &Snapshot) -> AutomationSummary {
    let a = &s.automation;
    if s.service == "local" || !a.enabled {
        return AutomationSummary::default();
    }
    let status = state(a);
    let mut bar = AutomationSummary {
        status: status.into(),
        ..Default::default()
    };
    if status == "enabled"
        && let Some(rule) = &a.active_rule
    {
        bar.rule = rule.as_str().into();
    }
    if status == "manual_override"
        && let Some(until) = a.override_until
    {
        // Both timestamps belong to the owner. The next status poll, not
        // the UI clock, decides when rules start running again.
        let minutes = until.saturating_sub(s.timestamp).div_ceil(60_000);
        bar.minutes = i32::try_from(minutes).unwrap_or(i32::MAX);
    }
    if matches!(status, "manual_override" | "paused")
        && let Some(action) = pause_action(a)
    {
        bar.resume = action.token;
    }
    bar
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
    let status = state(a);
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
    first.choices = model(toggle.into_iter().map(command).chain(pause_action(a)));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::RuleStatus;

    fn active() -> Snapshot {
        let rule = Rule {
            name: "quiet".into(),
            profile: "balanced".into(),
            event: Trigger::AcConnected,
            disabled: false,
            threshold: None,
            restore_threshold: None,
            duration_ms: None,
            cooldown_ms: None,
        };
        Snapshot {
            service: "ready".into(),
            timestamp: 100_000,
            automation: AutomationStatus {
                enabled: true,
                active_rule: Some(rule.name.clone()),
                automatic_profiles: vec![rule.profile.clone()],
                rule_details: vec![RuleStatus { rule, error: None }],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn home_only_reports_active_automation_from_the_service() {
        let mut s = active();
        let bar = summary(&s);
        assert_eq!(bar.status, "enabled");
        assert_eq!(bar.rule, "quiet");
        assert!(bar.resume.is_empty());
        s.automation.enabled = false;
        assert_eq!(summary(&s), AutomationSummary::default());
        s.automation.enabled = true;
        s.service = "local".into();
        assert_eq!(summary(&s), AutomationSummary::default());
    }

    #[test]
    fn manual_override_uses_service_time_and_requires_a_runnable_rule_to_resume() {
        let mut s = active();
        s.automation.override_until = Some(s.timestamp + 60_001);
        let bar = summary(&s);
        assert_eq!(bar.status, "manual_override");
        assert!(bar.rule.is_empty());
        assert_eq!(bar.minutes, 2);
        assert!(matches!(
            serde_json::from_str::<Action>(&bar.resume).unwrap(),
            Action::Automation { command } if command == "resume"
        ));
        s.timestamp += 1;
        assert_eq!(summary(&s).minutes, 1);
        s.automation.paused = true;
        let paused = summary(&s);
        assert_eq!(paused.status, "paused");
        assert_eq!(paused.minutes, 0);
        assert_eq!(paused.resume, bar.resume);
        s.automation.automatic_profiles.clear();
        assert!(summary(&s).resume.is_empty());
    }
}
