//! Thresholds are explicitly configured for named sensors and units.
//! Notification state never participates in thermal control.
use crate::core::{Failure, Sensor, profile::invalid};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AlertRule {
    pub sensor: String,
    pub unit: String,
    pub threshold: f64,
    pub restore_threshold: f64,
    #[serde(default)]
    pub duration_ms: u64,
}

impl AlertRule {
    pub fn validate(&self) -> Result<(), Failure> {
        if self.sensor.trim().is_empty()
            || self.unit.trim().is_empty()
            || !self.threshold.is_finite()
            || !self.restore_threshold.is_finite()
            || self.restore_threshold == self.threshold
        {
            return Err(invalid("Invalid alert channel or recovery threshold"));
        }
        Ok(())
    }
}

#[derive(Default, Debug)]
pub struct AlertState {
    pub active: bool,
    since: Option<u64>,
}

impl AlertState {
    /// Return a transition once. A missing value is neither zero nor a recovery.
    pub fn update(&mut self, rule: &AlertRule, sensors: &[Sensor], now: u64) -> Option<String> {
        let Some(s) = sensors.iter().find(|s| {
            s.id == rule.sensor
                && s.unit == rule.unit
                && s.status == "valid"
                && s.value.is_some_and(f64::is_finite)
        }) else {
            self.since = None;
            return None;
        };
        let v = s.value?;
        let high = rule.threshold > rule.restore_threshold;
        if self.active {
            if (high && v <= rule.restore_threshold) || (!high && v >= rule.restore_threshold) {
                self.active = false;
                self.since = None;
                return Some(format!("{} recovered", s.id));
            }
        } else if (high && v >= rule.threshold) || (!high && v <= rule.threshold) {
            if now.saturating_sub(*self.since.get_or_insert(now)) >= rule.duration_ms {
                self.active = true;
                return Some(format!("{} alert at {v} {}", s.id, s.unit));
            }
        } else {
            self.since = None;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_samples_never_raise_or_clear_a_fan_alarm() {
        let rule = AlertRule {
            sensor: "fan".into(),
            unit: "RPM".into(),
            threshold: 200.,
            restore_threshold: 500.,
            duration_ms: 1000,
        };
        let mut a = AlertState::default();
        let mut feed = |value, now| {
            a.update(
                &rule,
                &[Sensor {
                    id: "fan".into(),
                    unit: "RPM".into(),
                    status: "valid".into(),
                    value,
                    ..Default::default()
                }],
                now,
            )
        };
        assert!(feed(None, 0).is_none());
        assert!(feed(Some(0.), 1000).is_none());
        assert!(feed(None, 2000).is_none());
        assert!(feed(Some(0.), 3000).is_none());
        assert!(feed(Some(100.), 4000).is_some());
        assert!(feed(None, 5000).is_none());
        assert!(feed(Some(300.), 6000).is_none());
        assert!(feed(Some(520.), 7000).unwrap().contains("recovered"));
    }
}
