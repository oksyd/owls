//! Recent readings stay in memory and never bridge a missing sample.
use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write;

use crate::core::{Sensor, Snapshot};

use super::{Graph, model, view::sensor_name};

const HOUR: u64 = 3_600_000;
const MAX_CHANNELS: usize = 128;
const MAX_SAMPLES: usize = 3_601;
// Polling starts after the scheduled delay; IPC time is additional.
const READ_TIMEOUT_MS: u64 = 12_000;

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
            .filter(|_| sensor.and_then(sample).is_some())
            .unwrap_or((-1., -1.))
    }
}

struct Series {
    // Only identity and units survive disconnection. Never advertise a
    // previous reading, timestamp or aggregate as a live measurement.
    missing: Sensor,
    points: VecDeque<(u64, Option<f64>)>,
}

impl Series {
    fn new(s: &Sensor) -> Self {
        Self {
            missing: Sensor {
                id: s.id.clone(),
                device: s.device.clone(),
                name: s.name.clone(),
                kind: s.kind.clone(),
                unit: s.unit.clone(),
                source: s.source.clone(),
                status: "unavailable".into(),
                ..Default::default()
            },
            points: VecDeque::new(),
        }
    }

    fn matches(&self, s: &Sensor) -> bool {
        self.missing.device == s.device
            && self.missing.kind == s.kind
            && self.missing.unit == s.unit
            && self.missing.source == s.source
    }

    fn push(&mut self, time: u64, sample: Option<f64>, interval_ms: u64) {
        if let Some(&(last, previous)) = self.points.back() {
            if time < last {
                self.points.clear();
            } else if previous.is_none() && sample.is_none() {
                // One separator is enough for an entire offline interval.
                self.points.pop_back();
            } else if time - last < 900 && sample.is_some() == previous.is_some() {
                return;
            } else if time - last > interval_ms + READ_TIMEOUT_MS
                && previous.is_some()
                && sample.is_some()
            {
                self.points.push_back((time - 1, None));
            }
        }
        self.points.push_back((time, sample));
        while self.points.len() > MAX_SAMPLES
            || self.points.front().is_some_and(|(t, _)| time - t > HOUR)
        {
            self.points.pop_front();
        }
    }
}

fn sample(s: &Sensor) -> Option<f64> {
    s.value.filter(|v| v.is_finite() && s.status == "valid")
}

#[derive(Default)]
pub struct History {
    series: BTreeMap<String, Series>,
    primary: String,
    comparison: String,
    interval_ms: u64,
}

impl History {
    pub fn expect_poll(&mut self, interval_ms: u64) {
        self.interval_ms = interval_ms;
    }

    pub fn interrupt(&mut self) {
        // Even a short service outage breaks continuity. End each segment
        // on its own clock without guessing the next provider timestamp.
        for series in self.series.values_mut() {
            if let Some(&(last, Some(_))) = series.points.back() {
                series.push(last, None, 0);
            }
        }
    }

    pub fn push(&mut self, snap: &Snapshot) {
        let sensors: BTreeMap<_, _> = snap
            .sensors
            .iter()
            .filter(|s| self.series.contains_key(&s.id))
            .map(|s| (s.id.as_str(), s))
            .collect();
        self.series.retain(|id, series| {
            if let Some(s) = sensors.get(id.as_str()) {
                return series.matches(s);
            }
            if *id != self.primary && *id != self.comparison {
                return false;
            }
            // A sleeping GPU may disappear from the inventory altogether.
            // Keep its graph until its last measurement leaves the window.
            series.push(snap.timestamp, None, 0);
            series.points.iter().rev().any(|(_, value)| value.is_some())
        });
        if !self.series.contains_key(&self.comparison) {
            self.comparison.clear();
        }
        if !self.series.contains_key(&self.primary) {
            self.primary = std::mem::take(&mut self.comparison);
        }
        if self.primary.is_empty()
            && let Some(sensor) = snap
                .sensors
                .iter()
                .filter(|s| sample(s).is_some())
                .min_by_key(|s| match s.kind.as_str() {
                    "temperature" if s.device == "cpu" => 0,
                    "temperature" => 1,
                    "utilization" => 2,
                    _ => 3,
                })
        {
            self.primary.clone_from(&sensor.id);
            if let Some(other) = snap.sensors.iter().find(|s| {
                sample(s).is_some()
                    && s.id != sensor.id
                    && s.kind == sensor.kind
                    && s.unit == sensor.unit
                    && s.device != sensor.device
            }) {
                self.comparison.clone_from(&other.id);
            }
        }
        for s in &snap.sensors {
            self.record(s, snap.timestamp);
        }
    }

    fn record(&mut self, s: &Sensor, now: u64) {
        // A selected channel may be past the first 128 on a many-core host.
        if self.series.len() >= MAX_CHANNELS && !self.series.contains_key(&s.id) {
            if self.selected(&s.id) == 0 {
                return;
            }
            if let Some(evict) = self
                .series
                .keys()
                .find(|id| self.selected(id) == 0)
                .cloned()
            {
                self.series.remove(&evict);
            }
        }
        let series = self
            .series
            .entry(s.id.clone())
            .or_insert_with(|| Series::new(s));
        if !series.matches(s) {
            *series = Series::new(s);
        }
        series.missing.name.clone_from(&s.name);
        let time = if s.timestamp == 0 { now } else { s.timestamp };
        series.push(time, sample(s), self.interval_ms);
    }

    pub fn select(&mut self, id: &str, snap: &Snapshot, compare: bool) {
        let Some(sensor) = snap.sensors.iter().find(|s| s.id == id) else {
            return;
        };
        if compare
            && self.selected(id) == 0
            && snap
                .sensors
                .iter()
                .any(|s| s.id == self.primary && s.unit == sensor.unit)
        {
            self.comparison = id.to_owned();
        } else {
            self.primary = id.to_owned();
            self.comparison.clear();
        }
        self.record(sensor, snap.timestamp);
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
        let lookup = |id: &str| {
            let series = self.series.get(id)?;
            match snap.sensors.iter().find(|s| s.id == id) {
                Some(s) => series.matches(s).then_some(s),
                None => Some(&series.missing),
            }
        };
        let Some(first) = lookup(&self.primary) else {
            return Graph::default();
        };
        let second = lookup(&self.comparison).filter(|s| s.unit == first.unit);
        let duration = minutes.clamp(1, 60) * 60_000;
        let cutoff = snap.timestamp.saturating_sub(duration);
        let points = |id: &str| {
            self.series
                .get(id)
                .into_iter()
                .flat_map(|series| &series.points)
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
            let sample = sample(s);
            let number = super::view::reading(sample, &s.unit);
            let unit = s.unit.as_str();
            if unit.is_empty() || (sample.is_some() && matches!(unit, "°C" | "°F" | "%")) {
                format!("{number}{unit}").into()
            } else {
                format!("{number} {unit}").into()
            }
        };
        Graph {
            primary: sensor_name(snap, first),
            primary_value: current(first),
            secondary: second.map(|s| sensor_name(snap, s)).unwrap_or_default(),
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
    use super::super::fixture;
    use super::*;

    #[test]
    fn slow_polls_stay_connected_but_a_missed_interval_breaks_the_trace() {
        for interval in [30_000, 60_000] {
            let (mut snap, mut history) = fixture::sample().unwrap();
            history.expect_poll(interval);
            snap.timestamp += interval + 400;
            history.push(&snap);
            let graph = history.graph(&snap, 5);
            assert_eq!(graph.line.matches('M').count(), 1);
            assert!(graph.line.contains('L'));
            snap.timestamp += 2 * interval;
            history.push(&snap);
            assert_eq!(history.graph(&snap, 5).line.matches('M').count(), 2);
        }
    }

    #[test]
    fn short_service_outage_breaks_both_traces_once() {
        let (mut snap, mut history) = fixture::sample().unwrap();
        history.interrupt();
        history.interrupt();
        snap.timestamp += 1_000;
        history.push(&snap);
        let graph = history.graph(&snap, 5);
        assert_eq!(graph.line.matches('M').count(), 2);
        assert_eq!(graph.comparison.matches('M').count(), 2);
    }

    #[test]
    fn missing_channels_return_with_a_gap_and_expire_without_losing_the_other_trace() {
        let (mut snap, mut history) = fixture::sample().unwrap();
        let cpu = snap.sensors.remove(0);
        for _ in 0..3 {
            snap.timestamp += 1_000;
            history.push(&snap);
        }
        let missing = history.graph(&snap, 5);
        assert_eq!(missing.primary, "CPU Package");
        assert_eq!(missing.primary_value, "— °C");
        assert!(!missing.line.is_empty() && missing.primary_x < 0.);
        assert_eq!(missing.secondary_value, "42°C");
        snap.sensors.push(cpu);
        snap.timestamp += 1_000;
        history.push(&snap);
        let resumed = history.graph(&snap, 5);
        assert_eq!(resumed.line.matches('M').count(), 2);
        assert_eq!(resumed.primary_x, 1.);
        assert_eq!(resumed.comparison.matches('M').count(), 1);
        snap.sensors.pop();
        snap.timestamp += HOUR + 1;
        history.push(&snap);
        assert!(!history.series.contains_key("cpu"));
        assert_eq!(history.graph(&snap, 60).primary, "GPU");
    }

    #[test]
    fn reused_sensor_ids_never_mix_incompatible_readings() {
        let (mut snap, mut history) = fixture::sample().unwrap();
        for field in ["unit", "source", "kind", "device"] {
            let sensor = &mut snap.sensors[0];
            match field {
                "unit" => sensor.unit = "%".into(),
                "source" => sensor.source = "other".into(),
                "kind" => sensor.kind = "utilization".into(),
                _ => sensor.device = "other".into(),
            }
            snap.timestamp += 1_000;
            history.push(&snap);
            assert_eq!(history.series["cpu"].points.len(), 1);
        }
    }

    #[test]
    fn default_and_explicit_selections_take_priority_on_large_hosts() {
        let (mut snap, _) = fixture::sample().unwrap();
        snap.sensors.splice(
            0..0,
            (0..=MAX_CHANNELS).map(|i| Sensor {
                id: format!("fan-{i}"),
                kind: "fan".into(),
                name: format!("Fan {i}"),
                unit: "RPM".into(),
                status: "valid".into(),
                value: Some(1200.),
                ..Default::default()
            }),
        );
        let mut history = History::default();
        history.push(&snap);
        let graph = history.graph(&snap, 1);
        assert!(!graph.line.is_empty() && !graph.comparison.is_empty());
        assert_eq!(history.series.len(), MAX_CHANNELS);
        history.select("cpu", &snap, false);
        history.select("gpu", &snap, false);
        assert_eq!(history.selected("gpu"), 1);
        assert_eq!(history.selected("cpu"), 0);
        history.select("cpu", &snap, true);
        assert_eq!(history.selected("cpu"), 2);
        history.select("fan-128", &snap, true);
        let graph = history.graph(&snap, 1);
        assert_eq!(graph.primary, "Fan 128");
        assert!(graph.secondary.is_empty() && !graph.line.is_empty());
        assert_eq!(history.series.len(), MAX_CHANNELS);
    }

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
        assert_eq!(history.series["package"].points.len(), 3);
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
