//! Recent readings stay in memory and never bridge a missing sample.
use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write;

use crate::core::{Sensor, Snapshot};

use super::{Graph, model};

const HOUR: u64 = 3_600_000;
const MAX_SAMPLES: usize = 3_601;
const MAX_GAP: u64 = 12_000;

#[derive(Default)]
struct Trace {
    line: String,
    area: String,
    end: Option<(f32, f32)>,
}

impl Trace {
    fn build(
        points: impl Iterator<Item = (u64, Option<f64>)>,
        now: u64,
        duration: u64,
        low: f64,
        high: f64,
    ) -> Self {
        let mut trace = Self::default();
        let mut segment = None;
        // Close each contiguous run against the baseline independently.
        // Keep every sample, including short peaks within the same pixel.
        for (time, value) in points.chain(std::iter::once((now, None))) {
            let Some(value) = value else {
                if let Some((offset, x)) = segment.take() {
                    trace.area.push_str(&trace.line[offset..]);
                    let _ = write!(trace.area, "V100H{x:.2}Z");
                }
                continue;
            };
            let x = 1. - (now - time) as f64 / duration as f64;
            let y = (high - value) / (high - low);
            let op = if segment.is_none() {
                segment = Some((trace.line.len(), x * 1000.));
                'M'
            } else {
                'L'
            };
            let _ = write!(trace.line, "{op}{:.2} {:.2}", x * 1000., y * 100.);
            trace.end = Some((x as f32, y as f32));
        }
        trace
    }

    fn marker(&self, sensor: Option<&Sensor>) -> (f32, f32) {
        self.end
            .filter(|_| {
                sensor.is_some_and(|s| s.status == "valid" && s.value.is_some_and(f64::is_finite))
            })
            .unwrap_or((-1., -1.))
    }
}

#[derive(Default)]
pub struct History {
    points: BTreeMap<String, VecDeque<(u64, Option<f64>)>>,
    primary: String,
    comparison: String,
}

impl History {
    pub fn push(&mut self, snap: &Snapshot) {
        self.points
            .retain(|id, _| snap.sensors.iter().any(|s| s.id == *id));
        if !self.points.contains_key(&self.primary) {
            self.primary = String::new();
            self.comparison = String::new();
        }
        if self.primary.is_empty()
            && let Some(sensor) = snap
                .sensors
                .iter()
                .filter(|s| s.status == "valid" && s.value.is_some())
                .min_by_key(|s| match s.kind.as_str() {
                    "temperature" if s.device == "cpu" => 0,
                    "temperature" => 1,
                    "utilization" => 2,
                    _ => 3,
                })
        {
            self.primary.clone_from(&sensor.id);
            if let Some(other) = snap.sensors.iter().find(|s| {
                s.status == "valid"
                    && s.value.is_some()
                    && s.id != sensor.id
                    && s.kind == sensor.kind
                    && s.unit == sensor.unit
                    && s.device != sensor.device
            }) {
                self.comparison.clone_from(&other.id);
            }
        }
        for s in &snap.sensors {
            // Keep selected channels available even on hosts with hundreds of cores.
            if self.points.len() >= 128 && !self.points.contains_key(&s.id) {
                continue;
            }
            let samples = self.points.entry(s.id.clone()).or_default();
            let time = if s.timestamp == 0 {
                snap.timestamp
            } else {
                s.timestamp
            };
            let sample = s.value.filter(|v| v.is_finite() && s.status == "valid");
            if let Some(&(last, previous)) = samples.back() {
                if time < last {
                    samples.clear();
                } else if time - last < 900 && sample.is_some() == previous.is_some() {
                    continue;
                } else if time - last > MAX_GAP {
                    samples.push_back((time - 1, None));
                }
            }
            samples.push_back((time, sample));
            while samples.len() > MAX_SAMPLES
                || samples.front().is_some_and(|(t, _)| time - t > HOUR)
            {
                samples.pop_front();
            }
        }
    }

    pub fn select(&mut self, id: &str, sensors: &[Sensor]) {
        let Some(sensor) = sensors.iter().find(|s| s.id == id) else {
            return;
        };
        if id == self.primary || id == self.comparison {
            self.primary = id.to_owned();
            self.comparison.clear();
        } else if sensors
            .iter()
            .any(|s| s.id == self.primary && s.unit == sensor.unit)
        {
            self.comparison = id.to_owned();
        } else {
            self.primary = id.to_owned();
            self.comparison.clear();
        }
        if !self.points.contains_key(id) {
            if let Some(evict) = self
                .points
                .keys()
                .find(|k| **k != self.primary && **k != self.comparison)
                .cloned()
            {
                self.points.remove(&evict);
            }
            self.points.entry(id.to_owned()).or_default();
        }
    }

    pub fn selected(&self, id: &str) -> i32 {
        if self.primary == id {
            1
        } else if self.comparison == id {
            2
        } else {
            0
        }
    }

    pub fn graph(&self, snap: &Snapshot, minutes: u64) -> Graph {
        let lookup = |id: &str| snap.sensors.iter().find(|s| s.id == id);
        let Some(first) = lookup(&self.primary) else {
            return Graph::default();
        };
        let second = lookup(&self.comparison).filter(|s| s.unit == first.unit);
        let duration = minutes.clamp(1, 60) * 60_000;
        let cutoff = snap.timestamp.saturating_sub(duration);
        let points = |id: &str| {
            self.points
                .get(id)
                .into_iter()
                .flatten()
                .copied()
                .filter(|(t, _)| *t >= cutoff && *t <= snap.timestamp)
        };
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        for (_, value) in points(&first.id).chain(second.into_iter().flat_map(|s| points(&s.id))) {
            if let Some(v) = value {
                low = low.min(v);
                high = high.max(v);
            }
        }
        if !(low.is_finite() && high.is_finite()) {
            (low, high) = (0., 1.);
        }
        if first.unit == "%" && low >= 0. && high <= 100. {
            (low, high) = (0., 100.);
        } else {
            let pad = ((high - low) * 0.15).max(1.);
            low = (low - pad).floor();
            high = (high + pad).ceil();
        }
        let trace = |s: &Sensor| Trace::build(points(&s.id), snap.timestamp, duration, low, high);
        let primary = trace(first);
        let comparison = second.map(trace).unwrap_or_default();
        let (primary_x, primary_y) = primary.marker(Some(first));
        let (secondary_x, secondary_y) = comparison.marker(second);
        let current = |s: &Sensor| {
            // History remains visible when the latest reading goes offline.
            let sample = s.value.filter(|v| v.is_finite() && s.status == "valid");
            let number = super::view::reading(sample, &s.unit);
            let unit = s.unit.as_str();
            if unit.is_empty() || (sample.is_some() && matches!(unit, "°C" | "°F" | "%")) {
                format!("{number}{unit}").into()
            } else {
                format!("{number} {unit}").into()
            }
        };
        Graph {
            primary: first.name.as_str().into(),
            primary_value: current(first),
            secondary: second.map(|s| s.name.as_str().into()).unwrap_or_default(),
            secondary_value: second.map(current).unwrap_or_default(),
            line: primary.line.into(),
            comparison: comparison.line.into(),
            area: primary.area.into(),
            comparison_area: comparison.area.into(),
            primary_x,
            primary_y,
            secondary_x,
            secondary_y,
            ticks: model((0..=4).map(|i| {
                let value = high - (high - low) * f64::from(i) / 4.;
                format!("{value:.2}")
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .into()
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_samples_within_one_hour_keep_their_peak() {
        let samples = [(0, Some(12.)), (1_000, Some(80.)), (2_000, Some(12.))];
        let trace = Trace::build(samples.into_iter(), 2_000, HOUR, 0., 100.);
        assert_eq!(trace.line.matches('L').count(), 2);
        assert!(trace.line.contains(" 20.00"));
        assert!(trace.area.starts_with(&trace.line));
    }

    #[test]
    fn gaps_and_timestamps_are_preserved() {
        let mut history = History::default();
        let mut snap = Snapshot {
            sensors: vec![Sensor {
                id: "package".into(),
                name: "CPU".into(),
                unit: "°C".into(),
                value: Some(0.),
                status: "valid".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        for (time, value) in [(1_000, Some(0.)), (2_000, None), (3_000, Some(12.))] {
            snap.timestamp = time;
            snap.sensors[0].value = value;
            history.push(&snap);
            history.push(&snap);
        }
        assert_eq!(history.points["package"].len(), 3);
        assert_eq!(history.graph(&snap, 1).line.matches('M').count(), 2);
        assert_eq!(history.graph(&snap, 1).area.matches('Z').count(), 2);
        assert_eq!(history.graph(&snap, 1).primary_x, 1.);
        snap.sensors[0].status = "offline".into();
        assert_eq!(history.graph(&snap, 1).primary_value, "— °C");
        assert!(history.graph(&snap, 1).primary_x < 0.);
        snap.sensors[0].status = "valid".into();
        snap.timestamp += HOUR;
        history.push(&snap);
        assert_eq!(history.graph(&snap, 1).line.matches('M').count(), 1);
    }
}
