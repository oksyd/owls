use crate::core::{
    Failure, Snapshot,
    profile::{BUILTINS, Profile, invalid},
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::Path, sync::Arc};

pub(crate) const MANUAL_OVERRIDE_MINUTES: u64 = 15;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub automation: Automation,
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub profiles: Vec<Profile>,
    #[serde(default)]
    pub alerts: Vec<crate::core::alerts::AlertRule>,
    #[serde(default)]
    pub curves: Vec<crate::core::cooling::Curve>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strix_pump: Option<StrixPump>,
}

/// AIO pump control is opt-in per physical installation. The installer must
/// confirm the pump accepts full PWM and supply its minimum working RPM.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrixPump {
    pub board: String,
    pub bios: String,
    pub minimum_rpm: u32,
    pub allow_full_speed: bool,
}
/// One immutable input to a provider probe, including the STRIX recovery path.
#[derive(Default)]
pub struct Cooling {
    #[cfg(target_os = "linux")]
    pub path: Option<std::path::PathBuf>,
    #[cfg(target_os = "linux")]
    pub pump: Option<StrixPump>,
    pub curves: Vec<crate::core::cooling::Curve>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Automation {
    pub enabled: bool,
    pub debounce_ms: u64,
}
impl Default for Automation {
    fn default() -> Self {
        Self {
            enabled: false,
            debounce_ms: 3000,
        }
    }
}
impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            automation: Automation::default(),
            rules: vec![],
            profiles: vec![],
            alerts: vec![],
            curves: vec![],
            strix_pump: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    AcConnected,
    AcDisconnected,
    BatteryBelow,
    CpuAbove,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub name: String,
    /// Older rule documents contain enabled rules without an explicit flag.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    pub event: Trigger,
    pub profile: String,
    pub threshold: Option<f64>,
    pub restore_threshold: Option<f64>,
    pub duration_ms: Option<u64>,
    pub cooldown_ms: Option<u64>,
}

impl Rule {
    pub fn validate(&self) -> Result<(), Failure> {
        if self.name.trim().is_empty()
            || self.name.len() > 128
            || self.name.chars().any(char::is_control)
            || self.profile.trim().is_empty()
        {
            return Err(invalid("Duplicate, empty rule or unknown profile"));
        }
        if matches!(self.event, Trigger::BatteryBelow | Trigger::CpuAbove) {
            let (Some(t), Some(r)) = (self.threshold, self.restore_threshold) else {
                return Err(invalid("Missing rule thresholds"));
            };
            if !t.is_finite()
                || !r.is_finite()
                || match self.event {
                    Trigger::BatteryBelow => t < 0. || r > 100. || t >= r,
                    _ => t <= r,
                }
            {
                return Err(invalid("Invalid hysteresis thresholds"));
            }
        }
        Ok(())
    }
}

impl Config {
    pub(crate) fn enabled_rules(&self) -> impl Iterator<Item = &Rule> {
        self.rules.iter().filter(|rule| !rule.disabled)
    }

    /// Turning off the last rule also disarms the master switch. Adding or
    /// restoring a rule later must not silently reactivate hardware writes.
    pub(crate) fn disarm_if_empty(&mut self) {
        if self.rules.iter().all(|rule| rule.disabled) {
            self.automation.enabled = false;
        }
    }

    pub fn cooling(&self, _path: Option<&Path>) -> Arc<Cooling> {
        Arc::new(Cooling {
            #[cfg(target_os = "linux")]
            path: _path.map(Path::to_owned),
            #[cfg(target_os = "linux")]
            pump: self.strix_pump.clone(),
            curves: self.curves.clone(),
        })
    }

    /// A profile name can be reused for different hardware targets. Resolve
    /// the named fan curves as well as the profile itself when comparing it.
    pub fn same_profile(&self, next: &Self, name: &str) -> bool {
        let previous = self.profiles.iter().find(|p| p.name == name);
        previous == next.profiles.iter().find(|p| p.name == name)
            && previous.is_none_or(|profile| {
                profile
                    .fans
                    .iter()
                    .filter_map(|fan| fan.curve.as_ref())
                    .all(|name| {
                        self.curves.iter().find(|c| &c.name == name)
                            == next.curves.iter().find(|c| &c.name == name)
                    })
            })
    }

    pub fn parse(raw: &str) -> Result<Self, Failure> {
        let mut c: Self = toml::from_str(raw).map_err(|e: toml::de::Error| {
            let line = e
                .span()
                .map_or(1, |s| raw[..s.start].lines().count().max(1));
            invalid(&format!("Invalid config.toml near line {line}"))
        })?;
        if c.version == 0 {
            for profile in &mut c.profiles {
                if profile.version == 0 {
                    profile.version = 1;
                }
            }
            c.version = 1;
        }
        c.disarm_if_empty();
        c.validate()?;
        Ok(c)
    }
    pub fn validate(&self) -> Result<(), Failure> {
        if self.version != 1
            || self.profiles.len() > 128
            || self.rules.len() > 128
            || self.alerts.len() > 128
        {
            return Err(invalid("Unsupported config version or too many entries"));
        }
        if self.curves.len() > 32 {
            return Err(invalid("Too many fan curves"));
        }
        if let Some(pump) = &self.strix_pump
            && (pump.board.trim().is_empty()
                || pump.bios.trim().is_empty()
                || pump.minimum_rpm == 0
                || pump.minimum_rpm >= u32::from(u16::MAX))
        {
            return Err(invalid("Invalid STRIX pump identity or minimum RPM"));
        }
        let mut curves = HashSet::new();
        for curve in &self.curves {
            if !curves.insert(&curve.name)
                || curve.name.is_empty()
                || curve.name.len() > 64
                || !curve
                    .name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                || matches!(curve.name.as_str(), "auto" | "silent" | "airflow")
                || curve.demand(Some(0.), None, 25.).is_none()
                || !curve.points.iter().all(|(t, _)| (-50.0..=150.).contains(t))
                || !curve.points.last().is_some_and(|p| p.1 == 100.)
            {
                return Err(invalid("Invalid or duplicate fan curve"));
            }
        }
        let mut sensors = HashSet::new();
        for rule in &self.alerts {
            rule.validate()?;
            if !sensors.insert(&rule.sensor) {
                return Err(invalid("Duplicate alert sensor"));
            }
        }
        let mut names = HashSet::new();
        for p in &self.profiles {
            p.validate()?;
            if BUILTINS.contains(&p.name.as_str()) || !names.insert(&p.name) {
                return Err(invalid("Profile name already exists"));
            }
        }
        let mut rules = HashSet::new();
        for rule in &self.rules {
            rule.validate()?;
            if !rules.insert(&rule.name)
                || !(BUILTINS.contains(&rule.profile.as_str()) || names.contains(&rule.profile))
            {
                return Err(invalid("Duplicate, empty rule or unknown profile"));
            }
        }
        Ok(())
    }
}

#[derive(Default, Debug)]
struct Condition {
    since: Option<u64>,
    last_fired: Option<u64>,
    error: Option<String>,
}
#[derive(Default, Debug)]
pub struct Policy {
    conditions: Vec<Condition>,
    pub active: Option<usize>,
    pub manual_until: Option<u64>,
    pub paused: bool,
}
impl Policy {
    /// Keep unchanged rules' cooldowns and failures across edits and deletions.
    pub fn reconcile(&mut self, old: &Config, new: &Config) {
        let unchanged = |rule: &Rule| old.same_profile(new, &rule.profile);
        let mut previous = std::mem::take(&mut self.conditions);
        self.conditions = new
            .rules
            .iter()
            .map(|rule| {
                old.rules
                    .iter()
                    .position(|r| r == rule)
                    .filter(|_| unchanged(rule))
                    .and_then(|i| previous.get_mut(i))
                    .map(std::mem::take)
                    .unwrap_or_default()
            })
            .collect();
        self.active = self
            .active
            .and_then(|i| old.rules.get(i))
            .filter(|r| unchanged(r))
            .and_then(|rule| new.rules.iter().position(|r| r == rule));
    }

    pub fn error(&self, i: usize) -> Option<&str> {
        self.conditions.get(i)?.error.as_deref()
    }

    pub fn applied(&mut self, i: usize, now: u64) {
        self.conditions[i].last_fired = Some(now);
        self.active = Some(i);
    }

    pub fn failed(&mut self, i: usize, message: String) {
        self.conditions[i].error = Some(message);
    }

    pub fn manual(&mut self, now: u64) {
        self.active = None;
        self.manual_until = Some(now.saturating_add(MANUAL_OVERRIDE_MINUTES * 60_000));
    }

    pub fn resume(&mut self) {
        self.paused = false;
        self.manual_until = None;
        for (i, condition) in self.conditions.iter_mut().enumerate() {
            if self.active != Some(i) {
                // Time spent paused is not evidence of a continuous trigger.
                condition.since = None;
                condition.error = None;
            }
        }
    }
    /// Select a candidate. Only a successful application may mark it active.
    pub fn evaluate(&mut self, config: &Config, state: &Snapshot, now: u64) -> Option<usize> {
        if !config.automation.enabled || self.paused {
            return None;
        }
        if self.manual_until.is_some_and(|until| now < until) {
            return None;
        }
        self.manual_until = None;
        self.conditions
            .resize_with(config.rules.len(), Condition::default);
        let mut winner = None;
        let mut best = 0;
        for (i, (condition, rule)) in self.conditions.iter_mut().zip(&config.rules).enumerate() {
            if rule.disabled {
                continue;
            }
            let limit = if condition.since.is_some() {
                rule.restore_threshold
            } else {
                rule.threshold
            };
            let (sample, priority, delay) = match rule.event {
                Trigger::AcConnected | Trigger::AcDisconnected => (
                    state
                        .ac_connected
                        .map(|ac| ac == (rule.event == Trigger::AcConnected)),
                    1,
                    config.automation.debounce_ms,
                ),
                Trigger::BatteryBelow => {
                    let low = state
                        .batteries
                        .iter()
                        .filter_map(|b| b.percent)
                        .filter(|p| p.is_finite())
                        .any(|p| limit.is_some_and(|t| p < t));
                    let complete = !state.batteries.is_empty()
                        && state
                            .batteries
                            .iter()
                            .all(|b| b.percent.is_some_and(f64::is_finite));
                    ((low || complete).then_some(low), 2, 0)
                }
                Trigger::CpuAbove => (
                    state
                        .cpu
                        .temperature_celsius
                        .filter(|t| t.is_finite())
                        .zip(limit)
                        .map(|(v, t)| v > t),
                    3,
                    0,
                ),
            };
            // An absent sample cannot clear a latched rule or rearm a failed
            // one. New rules still require a full interval of known samples.
            let matches = match sample {
                Some(value) => value,
                None if condition.error.is_some() => continue,
                None => self.active == Some(i),
            };
            if !matches {
                condition.since = None;
                condition.error = None;
                if self.active == Some(i) {
                    self.active = None;
                }
                continue;
            }
            // Wait for a fresh edge before retrying a failed action. Other
            // matching rules can still make progress.
            if condition.error.is_some() {
                continue;
            }
            let since = *condition.since.get_or_insert(now);
            if now.saturating_sub(since) >= delay.max(rule.duration_ms.unwrap_or(0))
                && priority > best
            {
                winner = Some(i);
                best = priority;
            }
        }
        if winner == self.active {
            return None;
        }
        if let Some(i) = winner {
            let condition = &self.conditions[i];
            if condition
                .last_fired
                .is_some_and(|t| now.saturating_sub(t) < config.rules[i].cooldown_ms.unwrap_or(0))
            {
                return None;
            }
        }
        winner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Battery;

    #[test]
    fn deleting_an_unrelated_rule_preserves_the_active_rule_and_its_cooldown() {
        let mut config = Config::parse(
            r#"
            version = 1
            [automation]
            enabled = true
            debounce_ms = 0
            [[rules]]
            name = "Dock"
            event = "ac_disconnected"
            profile = "silent"
            [[rules]]
            name = "AC"
            event = "ac_connected"
            profile = "balanced"
            cooldown_ms = 1000
        "#,
        )
        .unwrap();
        let mut policy = Policy::default();
        let mut state = Snapshot {
            ac_connected: Some(true),
            ..Default::default()
        };
        assert_eq!(policy.evaluate(&config, &state, 0), Some(1));
        policy.applied(1, 0);
        let old = config.clone();
        config.rules.remove(0);
        policy.reconcile(&old, &config);
        assert_eq!(policy.active, Some(0));
        state.ac_connected = Some(false);
        assert_eq!(policy.evaluate(&config, &state, 1), None);
        assert_eq!(policy.active, None);
        state.ac_connected = Some(true);
        assert_eq!(policy.evaluate(&config, &state, 999), None);
        assert_eq!(policy.evaluate(&config, &state, 1000), Some(0));
    }

    #[test]
    fn stable_edges_priority_and_manual_override() {
        let config=Config::parse("version=1\n[automation]\nenabled=true\n[[rules]]\nname='AC'\nevent='ac_connected'\nprofile='balanced'\n[[rules]]\nname='Low'\nevent='battery_below'\nthreshold=20\nrestore_threshold=30\nprofile='silent'").unwrap();
        let mut p = Policy::default();
        let mut s = Snapshot {
            ac_connected: Some(true),
            ..Default::default()
        };
        assert_eq!(p.evaluate(&config, &s, 0), None);
        assert_eq!(p.evaluate(&config, &s, 2999), None);
        assert_eq!(p.evaluate(&config, &s, 3000), Some(0));
        assert_eq!(p.active, None);
        p.applied(0, 3000);
        assert_eq!(p.evaluate(&config, &s, 3100), None);
        s.batteries.push(Battery {
            percent: Some(19.),
            ..Default::default()
        });
        assert_eq!(p.evaluate(&config, &s, 3200), Some(1));
        p.applied(1, 3200);
        s.batteries[0].percent = None;
        assert_eq!(p.evaluate(&config, &s, 3250), None);
        assert_eq!(p.active, Some(1));
        s.batteries[0].percent = Some(25.);
        assert_eq!(p.evaluate(&config, &s, 3300), None);
        s.batteries[0].percent = Some(30.);
        assert_eq!(p.evaluate(&config, &s, 3400), Some(0));
        p.manual(3500);
        assert_eq!(p.evaluate(&config, &s, 3600), None);
        assert_eq!(p.evaluate(&config, &s, 903500), Some(0));
    }
}
