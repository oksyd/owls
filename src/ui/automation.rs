//! Present the effective policy, including temporary overrides, in both menus.
use super::super::AutomationSummary;
use super::{Action, Choice, Row, Snapshot, choice, model, row};
use crate::core::{
    AutomationStatus, RuleStatus,
    policy::{Rule, Trigger},
    profile::BUILTINS,
};

const PROFILE_UNAVAILABLE: &str = "Profile unavailable for this device";

fn usable(status: &AutomationStatus) -> bool {
    status.rule_details.iter().any(|entry| {
        !entry.rule.disabled && status.automatic_profiles.contains(&entry.rule.profile)
    })
}

// An enabled rule can be waiting for a fresh trigger after a failed
// write, even while a different rule has applied successfully.
fn problem<'a>(a: &AutomationStatus, entry: &'a RuleStatus) -> Option<&'a str> {
    if entry.rule.disabled || a.config_error.is_some() {
        return None;
    }
    entry.error.as_deref().or_else(|| {
        (!a.automatic_profiles.contains(&entry.rule.profile)).then_some(PROFILE_UNAVAILABLE)
    })
}

pub(super) fn warnings(s: &Snapshot) -> impl Iterator<Item = &RuleStatus> {
    let a = &s.automation;
    let running = s.service != "local" && a.enabled && !a.paused && a.override_until.is_none();
    a.rule_details
        .iter()
        .filter(move |entry| running && problem(a, entry).is_some())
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
    let mut warnings = warnings(s);
    if let Some(first) = warnings.next() {
        bar.attention = first.rule.name.as_str().into();
        bar.issues = i32::try_from(1 + warnings.count()).unwrap_or(i32::MAX);
    }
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

pub(crate) fn command_preview(
    command: &str,
    s: &Snapshot,
    title: &impl Fn(&str) -> String,
) -> String {
    let mut lines = vec![format!(
        "{}    →    {}",
        title("automation"),
        title(command)
    )];
    if matches!(command, "enable" | "resume") {
        let a = &s.automation;
        if command == "resume" && a.override_until.is_some() {
            lines.push(title("override_ends"));
        }
        if usable(a) {
            lines.push(title("rules_may_run"));
        }
        for entry in a.rule_details.iter().filter(|entry| !entry.rule.disabled) {
            let rule = &entry.rule;
            lines.push(format!("\n{}   ·   {}", rule.name, describe(rule, title)));
            if let Some(error) = problem(a, entry) {
                let hint = if a.automatic_profiles.contains(&rule.profile) {
                    "rule_recheck"
                } else {
                    "rule_profile_unavailable"
                };
                lines.push(format!("{} · {}", title(error), title(hint)));
            }
        }
    }
    lines.join("\n")
}

fn toggled(a: &AutomationStatus, rule: &Rule) -> Option<(&'static str, Rule)> {
    // A missing profile can prevent enabling a rule, never disabling it.
    if rule.disabled && !a.automatic_profiles.contains(&rule.profile) {
        return None;
    }
    let mut next = rule.clone();
    next.disabled = !rule.disabled;
    Some((if next.disabled { "disable" } else { "enable" }, next))
}

pub(crate) fn toggle_label(a: &AutomationStatus, rule: &Rule) -> Option<&'static str> {
    let previous = a.rule_details.iter().find(|r| r.rule.name == rule.name)?;
    let (label, next) = toggled(a, &previous.rule)?;
    (&next == rule).then_some(label)
}

// The editor and the shortcut share the service's verified save preview.
// Only an exact change of the enabled flag may skip the editor.
pub(crate) fn is_toggle(s: &Snapshot, action: &Action) -> bool {
    let a = &s.automation;
    matches!(action, Action::RuleSave { previous: Some(name), rule, revision }
        if *revision != 0 && *revision == a.config_revision && a.config_error.is_none()
            && *name == rule.name && toggle_label(a, rule).is_some())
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
    } else if status == "manual_override"
        && let Some(until) = a.override_until
    {
        let seconds = until.saturating_sub(s.timestamp).div_ceil(1000);
        format!(
            "{} {:02}:{:02}",
            title("resume_in"),
            seconds / 60,
            seconds % 60
        )
    } else if status == "enabled"
        && let Some(name) = &a.active_rule
    {
        format!("{} · {name}", title("active"))
    } else {
        String::new()
    };
    let mut first = row("automation", &detail, status);
    if warnings(s).next().is_some() {
        first.status = "rule_attention".into();
    }
    let toggle = if editable && (a.enabled || usable(a)) {
        Some(if a.enabled { "disable" } else { "enable" })
    } else {
        None
    };
    first.choices = model(toggle.into_iter().map(command).chain(pause_action(a)));
    let mut result = vec![first];
    let save = |key: &str, previous: Option<String>, rule: Rule| {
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
            create.choices = model([save(
                "create_rule",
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
        } else if let Some(error) = problem(a, entry) {
            item.detail = format!("{}\n{}", item.detail, title(error)).into();
            if !a.automatic_profiles.contains(&rule.profile) {
                item.detail =
                    format!("{}\n{}", item.detail, title("rule_profile_unavailable")).into();
            } else if status == "enabled" {
                item.detail = format!("{}\n{}", item.detail, title("rule_wait_trigger")).into();
            }
            item.status = "error".into();
        } else if status == "enabled" && a.active_rule.as_ref() == Some(&rule.name) {
            item.value = "active".into();
        }
        if editable {
            // Keep Delete in place if a device comes or goes during polling.
            let switch = match toggled(a, rule) {
                Some((label, next)) => save(label, Some(rule.name.clone()), next),
                None => {
                    item.detail = format!("{}\n{}", item.detail, title(PROFILE_UNAVAILABLE)).into();
                    Choice {
                        label: "enable".into(),
                        ..Default::default()
                    }
                }
            };
            item.choices = model([
                save("edit_rule", Some(rule.name.clone()), rule.clone()),
                switch,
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
    use slint::Model;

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
    fn only_an_exact_rule_switch_can_go_directly_to_review() {
        let mut s = active();
        s.automation.config_revision = 7;
        let original = &mut s.automation.rule_details[0].rule;
        original.event = Trigger::BatteryBelow;
        original.threshold = Some(25.);
        original.restore_threshold = Some(40.);
        original.duration_ms = Some(2175);
        original.cooldown_ms = Some(30_000);
        let mut expected = original.clone();
        expected.disabled = true;
        s.automation.automatic_profiles.clear();
        let page = rows(&s, &str::to_owned);
        let action = |index| {
            serde_json::from_str::<Action>(&page[2].choices.row_data(index).unwrap().token).unwrap()
        };
        assert!(!is_toggle(&s, &action(0)));
        let mut disable = action(1);
        assert!(is_toggle(&s, &disable));
        let Action::RuleSave { rule, .. } = &mut disable else {
            unreachable!()
        };
        assert_eq!(*rule, expected);
        rule.cooldown_ms = None;
        assert!(!is_toggle(&s, &disable));
        s.automation.config_revision += 1;
        assert!(!is_toggle(&s, &action(1)));
        s.automation.rule_details[0].rule = expected;
        let page = rows(&s, &str::to_owned);
        assert!(page[2].choices.row_data(1).unwrap().token.is_empty());
        assert_eq!(page[2].choices.row_data(2).unwrap().label, "delete");
        assert!(page[2].detail.contains("Profile unavailable"));
    }

    #[test]
    fn a_working_fallback_does_not_hide_a_failed_rule() {
        let mut s = active();
        s.automation.config_revision = 1;
        let mut failed = s.automation.rule_details[0].clone();
        failed.rule.name = "Office".into();
        failed.error = Some("Readback mismatch".into());
        s.automation.rule_details.push(failed);
        let bar = summary(&s);
        assert_eq!(bar.issues, 1);
        assert_eq!(bar.attention, "Office");
        assert!(bar.resume.is_empty());
        let page = rows(&s, &str::to_owned);
        assert_eq!(page[0].status, "rule_attention");
        assert_eq!(page[0].detail, "active · quiet");
        assert_eq!(page[2].value, "active");
        assert_eq!(page[3].status, "error");
        assert!(page[3].detail.contains("Readback mismatch"));
        assert!(page[3].detail.contains("rule_wait_trigger"));
        s.automation.rule_details[1].rule.disabled = true;
        assert_eq!(summary(&s).issues, 0);
        s.automation.rule_details[1].rule.disabled = false;
        s.automation.rule_details[1].error = None;
        assert_eq!(summary(&s).issues, 0);
        assert!(rows(&s, &str::to_owned)[0].status.is_empty());
    }

    #[test]
    fn resume_discloses_the_override_and_distinguishes_blocked_profiles() {
        let mut s = active();
        s.automation.active_rule = None;
        let mut missing = s.automation.rule_details[0].clone();
        missing.rule.name = "Dock".into();
        missing.rule.profile = "Travel".into();
        let mut disabled = missing.clone();
        disabled.rule.name = "Skipped".into();
        disabled.rule.disabled = true;
        s.automation.rule_details[0].error = Some("Readback mismatch".into());
        s.automation.rule_details.extend([missing, disabled]);
        assert_eq!(summary(&s).issues, 2);
        s.automation.override_until = Some(s.timestamp + 30_000);
        assert_eq!(summary(&s).issues, 0);
        let resume = command_preview("resume", &s, &str::to_owned);
        assert!(resume.contains("override_ends") && resume.contains("rules_may_run"));
        assert!(resume.contains("quiet   ·   plugged_in → balanced"));
        assert!(resume.contains("Readback mismatch · rule_recheck"));
        assert!(resume.contains("Dock") && resume.contains("rule_profile_unavailable"));
        assert!(!resume.contains("Skipped"));
        s.automation.override_until = None;
        s.automation.paused = true;
        assert_eq!(summary(&s).issues, 0);
        assert!(!command_preview("pause", &s, &str::to_owned).contains("rules_may_run"));
        s.automation.enabled = false;
        s.automation.paused = false;
        let enable = command_preview("enable", &s, &str::to_owned);
        assert!(enable.contains("rules_may_run") && !enable.contains("override_ends"));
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
