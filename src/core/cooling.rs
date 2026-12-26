//! Fan demands are expressed in percent, never inferred RPM.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Curve {
    pub name: String,
    pub points: Vec<(f64, f64)>,
    pub hysteresis: f64,
}

impl Curve {
    pub fn preset(name: &str) -> Option<Self> {
        let points = match name {
            "silent" => vec![(35., 25.), (60., 40.), (75., 70.), (90., 100.)],
            "airflow" => vec![(30., 35.), (55., 60.), (75., 90.), (85., 100.)],
            _ => return None,
        };
        Some(Self {
            name: name.into(),
            points,
            hysteresis: 2.,
        })
    }

    /// Invalid curves or missing telemetry require firmware control.
    pub fn demand(
        &self,
        temperature: Option<f64>,
        previous: Option<f64>,
        floor: f64,
    ) -> Option<f64> {
        let temperature = temperature.filter(|v| v.is_finite())?;
        if !(2..=32).contains(&self.points.len())
            || !(0.0..=100.0).contains(&floor)
            || !(0.0..=10.0).contains(&self.hysteresis)
            || self
                .points
                .iter()
                .any(|(x, y)| !x.is_finite() || !(floor..=100.).contains(y))
            || self
                .points
                .windows(2)
                .any(|p| p[1].0 <= p[0].0 || p[1].1 < p[0].1)
        {
            return None;
        }
        let mut t = temperature;
        if let Some(last) = previous
            && last > t
            && last - t < self.hysteresis
        {
            t = last;
        }
        if t <= self.points[0].0 {
            return Some(self.points[0].1);
        }
        for pair in self.points.windows(2) {
            let [(a, lo), (b, hi)] = pair else {
                return None;
            };
            if t <= *b {
                return Some(lo + (hi - lo) * (t - a) / (b - a));
            }
        }
        self.points.last().map(|p| p.1)
    }
}

pub fn max_demand(sources: &[(&Curve, Option<f64>, Option<f64>)], floor: f64) -> Option<f64> {
    sources
        .iter()
        .filter_map(|(curve, t, prev)| curve.demand(*t, *prev, floor))
        .reduce(f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interpolation_hysteresis_fallback_and_floor() {
        let curve = Curve::preset("silent").unwrap();
        assert_eq!(curve.demand(Some(67.5), None, 25.), Some(55.));
        assert_eq!(curve.demand(Some(59.), Some(60.), 25.), Some(40.));
        assert_eq!(curve.demand(Some(60.), Some(59.), 25.), Some(40.));
        assert_eq!(curve.demand(Some(59.), None, 30.), None);
        assert_eq!(
            max_demand(&[(&curve, None, None), (&curve, Some(90.), None)], 25.),
            Some(100.)
        );
        assert_eq!(max_demand(&[(&curve, Some(f64::NAN), None)], 25.), None);
    }
}
