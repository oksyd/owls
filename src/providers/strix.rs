//! Smart Fan IV adjustments shared by the Linux provider and the in-memory lab.
use crate::core::cooling::Curve;
use serde_json::{Value, json};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::{Control, Settings, probe};

pub(super) fn offers(
    temperatures: [u8; 5],
    original: [u8; 4],
    pump: bool,
    curves: &[Curve],
) -> Vec<(String, [u8; 4])> {
    if pump {
        return if original == [255; 4] {
            vec![]
        } else {
            vec![("boost".into(), [255; 4])]
        };
    }
    Curve::preset("airflow")
        .iter()
        .chain(curves)
        .filter_map(|spec| {
            let mut duty = original;
            for (d, t) in duty.iter_mut().zip(temperatures) {
                let pct = spec.demand(Some(t.into()), None, 25.)?;
                *d = (*d).max((pct * 255. / 100.).ceil() as u8);
            }
            (duty != original).then(|| (spec.name.clone(), duty))
        })
        .collect()
}

pub(super) fn points(temperatures: [u8; 5], duty: [u8; 4], offers: &[(String, [u8; 4])]) -> Value {
    let mut rows = Vec::new();
    for (i, temp) in temperatures.iter().enumerate() {
        // The fifth point is hardware overheat protection and never changes.
        let pwm = duty.get(i).copied().unwrap_or(255);
        let targets = offers
            .iter()
            .map(|(name, values)| (name.clone(), json!(values.get(i).copied().unwrap_or(255))))
            .collect::<serde_json::Map<_, _>>();
        rows.push(json!({"temperature_celsius":temp,"pwm":pwm,"targets":targets}));
    }
    Value::Array(rows)
}

pub(super) fn condition(restore: bool, pump: bool) -> &'static str {
    if restore {
        "Restore the recorded Smart Fan IV curve"
    } else if pump {
        "Set all AIO pump curve targets to 100%. Check actual PWM and RPM separately"
    } else {
        "Raise duty only at existing Smart Fan IV points"
    }
}
