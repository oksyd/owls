use super::graphics;
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::win32::{self, policy},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Control {
    // PERFBOOSTMODE has several enabled levels. Remember the actual one
    // per scheme and power source instead of normalizing it on restoration.
    previous: BTreeMap<(u128, bool), u32>,
    live: Option<(policy::Policy, Vec<Capability>)>,
}

impl Control {
    fn enabled(&self, p: &policy::Policy) -> u32 {
        p.boost
            .filter(|&v| v != 0)
            .or_else(|| self.previous.get(&(p.active.to_u128(), p.ac?)).copied())
            .unwrap_or(1)
    }

    pub(super) fn publish(&mut self, state: &mut Snapshot, allow: bool) {
        self.live = None;
        let Some(p) = policy::read(state.ac_connected) else {
            return;
        };
        let console = win32::graphics::local_console();
        let base = |can_change: bool| {
            let status = if !allow || !can_change {
                Status::ReadOnly
            } else if !console {
                Status::Blocked
            } else {
                Status::Available
            };
            Capability {
                status,
                controller: "Windows Power API".into(),
                readable: true,
                writable: status == Status::Available,
                verified: true,
                restorable: status == Status::Available,
                persistence: "power_plan".into(),
                updated_at: state.timestamp,
                condition: if status == Status::Blocked {
                    "Use the active user's local console for power changes".into()
                } else {
                    String::new()
                },
                ..Default::default()
            }
        };
        let selected = policy::name(p.active);
        let choices: Vec<_> = p.schemes.iter().copied().map(policy::name).collect();
        let choice_labels = choices
            .iter()
            .zip(&p.schemes)
            .filter(|(key, _)| key.starts_with("scheme-"))
            .filter_map(|(key, &id)| Some((key.clone(), policy::friendly_name(id)?)))
            .collect();
        let mut caps = vec![Capability {
            id: "windows.power_scheme".into(),
            device: "system".into(),
            kind: "performance_profile".into(),
            source: "PowerGetActiveScheme".into(),
            current: json!(selected),
            choices,
            choice_labels,
            ..base(allow && p.allowed())
        }];
        if let (Some(ac), Some(index)) = (p.ac, p.boost) {
            let supply = if ac { "ac" } else { "dc" };
            caps.push(Capability {
                id: format!("windows.boost.{selected}.{supply}"),
                device: "cpu".into(),
                kind: "cpu_boost".into(),
                source: format!("PERFBOOSTMODE {selected} {supply} ({index})"),
                current: json!(index != 0),
                ..base(allow && p.adjustable(self.enabled(&p)))
            });
        }
        state.capabilities.extend_from_slice(&caps);
        self.live = Some((p, caps));
    }

    pub(super) fn write(&mut self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        let (p, controls) = self.live.take().ok_or_else(graphics::unsupported)?;
        if !cap.writable || !controls.contains(cap) {
            return Err(graphics::unsupported());
        }
        let result = match cap.kind.as_str() {
            "performance_profile" => p.select(value.as_str().ok_or_else(graphics::unsupported)?),
            "cpu_boost" => {
                let on = value.as_bool().ok_or_else(graphics::unsupported)?;
                let result = p.change(self.enabled(&p), on);
                if result.is_ok()
                    && !on
                    && let (Some(ac), Some(previous @ 1..)) = (p.ac, p.boost)
                {
                    self.previous.insert((p.active.to_u128(), ac), previous);
                }
                result
            }
            _ => return Err(graphics::unsupported()),
        };
        result.map_err(|reason| match reason {
            policy::Error::Denied => Failure::new(4, "Windows power policy access denied"),
            policy::Error::Changed => Failure::new(
                6,
                "Power scheme, supply or boost policy changed. Preview again",
            ),
            policy::Error::Rejected => Failure::new(8, "Windows rejected the power policy update"),
            policy::Error::Uncertain => Failure::new(
                12,
                "Check the active power plan. Windows policy readback did not match",
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve_enabled_boost_index_only_on_the_matching_plan_and_supply() {
        let mut control = Control::default();
        let mut p = policy::Policy {
            active: Default::default(),
            schemes: vec![],
            boost: Some(0),
            ac: Some(true),
        };
        control.previous.insert((p.active.to_u128(), true), 4);
        assert_eq!(control.enabled(&p), 4);
        p.ac = Some(false);
        assert_eq!(control.enabled(&p), 1);
        p.ac = Some(true);
        p.active.data1 = 7;
        assert_eq!(control.enabled(&p), 1);
        p.boost = Some(6);
        assert_eq!(control.enabled(&p), 6);
    }
}
