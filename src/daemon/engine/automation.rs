//! Rule previews, persistent edits, and the background worker share one plan.
use super::{Engine, Result, note};
use crate::core::{
    Action, Failure, Request, RuleStatus, Snapshot,
    control::Control,
    now_ms,
    profile::{BUILTINS, Profile, invalid},
    safety::Operation,
};
use serde_json::{Value, json};
use std::collections::HashMap;

fn same_setting(input: &Operation, target: &Operation) -> bool {
    use Control::{ChargeLimit, ChargeThresholds, FanCurve, FanMode, FullCharge};
    input.capability.device == target.capability.device
        && (input.capability.kind == target.capability.kind
            || matches!(
                (&input.control, &target.control),
                (FanMode(_), FanCurve(_))
                    | (
                        FullCharge(_) | ChargeLimit(_) | ChargeThresholds(_),
                        ChargeLimit(_) | ChargeThresholds(_)
                    )
            ))
}

impl Engine {
    fn automatic_plan(&self, name: &str) -> Result<Vec<Operation>> {
        self.profile(name)?.automatic_plan(&self.state)
    }

    /// Match the devices resolved by the same planner that runs each rule.
    /// The two threshold forms and a fan's automatic mode address the same
    /// physical settings as their counterparts in a profile.
    pub(super) fn overrides_rules(&self, ops: &[Operation]) -> bool {
        if !self.config.automation.enabled || self.policy.paused || self.config_error.is_some() {
            return false;
        }
        let changed = ops
            .iter()
            .filter(|op| op.capability.current != op.desired());
        let conflicts = |target: &Operation| changed.clone().any(|op| same_setting(op, target));
        // A missing reading can make an entire profile temporarily unavailable.
        // Its remaining settings still belong to the active rule.
        (self.policy.active.is_some() && self.applied.automatic_targets().iter().any(conflicts))
            || self.config.enabled_rules().any(|rule| {
                self.automatic_plan(&rule.profile)
                    .is_ok_and(|plan| plan.iter().any(conflicts))
            })
    }

    pub(super) fn reconcile_profiles(&mut self, failed: bool) {
        if self.applied.reconcile(&self.state)
            && self.policy.active.take().is_some()
            && !self.policy.paused
        {
            self.policy.paused = true;
            note(
                &mut self.alerts,
                if failed {
                    "Automation paused after failed action"
                } else {
                    "Applied settings changed externally. Automation paused."
                },
            );
        }
    }

    pub(super) fn describe_profiles(&self, state: &mut Snapshot) {
        let builtins = BUILTINS
            .into_iter()
            .filter_map(|name| Profile::builtin(state, name))
            .collect::<Vec<_>>();
        let status = &mut state.automation;
        status.config_revision = self.config_revision;
        status.config_error = self.config_error.as_ref().map(|e| e.message.clone());
        status.enabled =
            self.config.automation.enabled && self.config.enabled_rules().next().is_some();
        status.paused = status.enabled && (self.policy.paused || self.config_error.is_some());
        status.active_rule = self
            .policy
            .active
            .filter(|_| !status.paused && status.enabled)
            .filter(|&i| {
                self.applied.automatic_name(&self.state)
                    == Some(self.config.rules[i].profile.as_str())
            })
            .map(|i| self.config.rules[i].name.clone());
        status.override_until = self
            .policy
            .manual_until
            .filter(|t| status.enabled && !status.paused && *t > now_ms());
        status.rules = self.config.rules.iter().map(|r| r.name.clone()).collect();
        let mut availability = HashMap::new();
        state.profiles.clear();
        status.automatic_profiles.clear();
        let custom = self
            .config
            .profiles
            .iter()
            .filter(|_| self.config_error.is_none());
        for profile in builtins.iter().chain(custom) {
            state.profiles.push(profile.name.clone());
            let error = profile.automatic_plan(&self.state).err().map(|e| e.message);
            if error.is_none() && self.config_error.is_none() {
                status.automatic_profiles.push(profile.name.clone());
            }
            availability.insert(&profile.name, error);
        }
        status.rule_details =
            self.config
                .rules
                .iter()
                .enumerate()
                .map(|(i, rule)| {
                    let error = if rule.disabled {
                        None
                    } else {
                        self.policy.error(i).map(str::to_owned).or_else(|| {
                            availability.get(&rule.profile).cloned().unwrap_or_else(|| {
                                Some("Profile unavailable for this device".into())
                            })
                        })
                    };
                    RuleStatus {
                        rule: rule.clone(),
                        error,
                    }
                })
                .collect();
    }

    pub(super) fn edit_rule(&mut self, request: &Request, revision: u64) -> Result<Value> {
        if revision != self.config_revision {
            return Err(Failure::new(
                6,
                "Service settings changed. Reopen the rule and review it again",
            ));
        }
        if !request.dry_run && (!request.confirmed || request.expected_revision.is_none()) {
            return Err(Failure::new(11, "Preview and confirm the rule change"));
        }
        let mut config = self.config.clone();
        let index = |name: &str| {
            self.config
                .rules
                .iter()
                .position(|r| r.name == name)
                .ok_or_else(|| invalid("Rule not found"))
        };
        let (command, rule, changes) = match &request.action {
            Action::RuleSave { previous, rule, .. } => {
                rule.validate()?;
                let command = if let Some(name) = previous {
                    config.rules[index(name)?] = rule.clone();
                    "edit_rule"
                } else {
                    config.rules.push(rule.clone());
                    "create_rule"
                };
                // A missing device must not prevent disarming its rule. The
                // configuration still validates names, profiles and inputs.
                let plan = if rule.disabled {
                    Vec::new()
                } else {
                    self.automatic_plan(&rule.profile)?
                };
                let changes = plan
                    .iter()
                    .map(|op| {
                        json!({
                            "kind": op.capability.kind,
                            "device": op.capability.device,
                            "value": op.desired(),
                        })
                    })
                    .collect::<Vec<_>>();
                (command, rule.clone(), changes)
            }
            Action::RuleDelete { name, .. } => {
                let rule = config.rules.remove(index(name)?);
                ("delete_rule", rule, vec![])
            }
            _ => unreachable!(),
        };
        config.disarm_if_empty();
        let turns_off = self.config.automation.enabled && !config.automation.enabled;
        self.update(config, request.dry_run)?;
        Ok(json!({"command": command, "rule": rule, "changes": changes, "turns_off": turns_off}))
    }

    pub(super) fn automation_command(&mut self, command: &str, preview: bool) -> Result<()> {
        let enabled = self.config.automation.enabled;
        if matches!(command, "enable" | "disable") && enabled == (command == "enable") {
            // Repeating enable must not clear a pause or a manual override.
            return Ok(());
        }
        if !enabled && matches!(command, "pause" | "resume") {
            return Err(invalid("Enable automation before pausing or resuming"));
        }
        if matches!(command, "enable" | "resume") {
            let mut reason = None;
            let usable = self.config.enabled_rules().any(|rule| {
                reason = self.automatic_plan(&rule.profile).err();
                reason.is_none()
            });
            if !usable {
                return Err(reason.unwrap_or_else(|| {
                    invalid(if self.config.rules.is_empty() {
                        "Add a rule before enabling automation"
                    } else {
                        "Enable a rule before enabling automation"
                    })
                }));
            }
        }
        match command {
            "enable" | "disable" => {
                let mut config = self.config.clone();
                config.automation.enabled = command == "enable";
                self.update(config, preview)?;
                if !preview && command == "enable" {
                    self.policy.resume();
                }
            }
            "pause" | "resume" => {
                if !preview {
                    self.state.revision = self.state.revision.saturating_add(1);
                    if command == "pause" {
                        self.policy.paused = true;
                    } else {
                        self.policy.resume();
                    }
                }
            }
            _ => return Err(invalid("Unknown automation command")),
        }
        Ok(())
    }

    pub(super) fn automation_tick(&mut self, now: u64) {
        if self.config_error.is_some() {
            return;
        }
        let Some(i) = self.policy.evaluate(&self.config, &self.state, now) else {
            return;
        };
        if self.reload(true) {
            return;
        }
        let rule = &self.config.rules[i];
        let name = rule.name.clone();
        let profile = rule.profile.clone();
        let error = match self.automatic_plan(&profile) {
            Ok(ops) => {
                let result = self.apply(ops, Some(&profile), false, false, true);
                if result.success {
                    self.policy.applied(i, now);
                    note(&mut self.history, &format!("Rule {name}"));
                    return;
                }
                result.message
            }
            Err(error) => error.message,
        };
        note(&mut self.history, &format!("Rule {name} — {error}"));
        self.policy.failed(i, error);
    }
}
