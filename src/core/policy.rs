use crate::core::{
    Failure, Snapshot,
    profile::{BUILTINS, Profile, invalid},
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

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
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrixPump {
    pub board: String,
    pub bios: String,
    pub minimum_rpm: u32,
    pub allow_full_speed: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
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
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub name: String,
    pub event: Trigger,
    pub profile: String,
    pub threshold: Option<f64>,
    pub restore_threshold: Option<f64>,
    pub duration_ms: Option<u64>,
    pub cooldown_ms: Option<u64>,
}

impl Config {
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
            if rule.name.trim().is_empty()
                || rule.name.len() > 128
                || !rules.insert(&rule.name)
                || !(BUILTINS.contains(&rule.profile.as_str()) || names.contains(&rule.profile))
            {
                return Err(invalid("Duplicate, empty rule or unknown profile"));
            }
            if matches!(rule.event, Trigger::BatteryBelow | Trigger::CpuAbove) {
                let (Some(t), Some(r)) = (rule.threshold, rule.restore_threshold) else {
                    return Err(invalid("Missing rule thresholds"));
                };
                if !t.is_finite()
                    || !r.is_finite()
                    || match rule.event {
                        Trigger::BatteryBelow => t < 0. || r > 100. || t >= r,
                        _ => t <= r,
                    }
                {
                    return Err(invalid("Invalid hysteresis thresholds"));
                }
            }
        }
        Ok(())
    }
}

#[derive(Default, Debug)]
struct Condition {
    since: Option<u64>,
    last_fired: Option<u64>,
}
#[derive(Default, Debug)]
pub struct Policy {
    conditions: Vec<Condition>,
    pub active: Option<usize>,
    pub manual_until: Option<u64>,
    pub paused: bool,
}
impl Policy {
    pub fn manual(&mut self, now: u64) {
        self.active = None;
        self.manual_until = Some(now.saturating_add(900_000));
    }
    /// Emit only on transitions. A failed action is not retried while the event stays active.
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
            let limit = if condition.since.is_some() {
                rule.restore_threshold
            } else {
                rule.threshold
            };
            let (matches, priority, delay) = match rule.event {
                Trigger::AcConnected | Trigger::AcDisconnected => (
                    state.ac_connected == Some(rule.event == Trigger::AcConnected),
                    1,
                    config.automation.debounce_ms,
                ),
                Trigger::BatteryBelow => (
                    state
                        .batteries
                        .iter()
                        .filter_map(|b| b.percent)
                        .any(|p| limit.is_some_and(|t| p < t)),
                    2,
                    0,
                ),
                Trigger::CpuAbove => (
                    state
                        .cpu
                        .temperature_celsius
                        .zip(limit)
                        .is_some_and(|(v, t)| v > t),
                    3,
                    0,
                ),
            };
            if !matches {
                condition.since = None;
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
            let condition = &mut self.conditions[i];
            if condition
                .last_fired
                .is_some_and(|t| now.saturating_sub(t) < config.rules[i].cooldown_ms.unwrap_or(0))
            {
                return None;
            }
            condition.last_fired = Some(now);
        }
        self.active = winner;
        winner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Battery;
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
        assert_eq!(p.evaluate(&config, &s, 3100), None);
        s.batteries.push(Battery {
            percent: Some(19.),
            ..Default::default()
        });
        assert_eq!(p.evaluate(&config, &s, 3200), Some(1));
        s.batteries[0].percent = Some(25.);
        assert_eq!(p.evaluate(&config, &s, 3300), None);
        s.batteries[0].percent = Some(30.);
        assert_eq!(p.evaluate(&config, &s, 3400), Some(0));
        p.manual(3500);
        assert_eq!(p.evaluate(&config, &s, 3600), None);
        assert_eq!(p.evaluate(&config, &s, 903500), Some(0));
    }
}
