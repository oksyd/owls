use super::Sample;
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::win32::brightness::Backlight,
};
use serde_json::{Value, json};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Panel {
    sample: Option<Sample<Option<Backlight>>>,
    live: Option<(Capability, Backlight)>,
    detected: bool,
}

impl Panel {
    pub(super) fn publish(&mut self, s: &mut Snapshot, enabled: bool) {
        self.publish_with(s, enabled, Backlight::read);
    }

    fn publish_with(
        &mut self,
        s: &mut Snapshot,
        enabled: bool,
        read: impl FnOnce() -> Option<Backlight>,
    ) {
        self.live = None;
        if s.device.kind != "laptop" {
            self.sample = None;
            self.detected = false;
            return;
        }
        let channel = crate::providers::generic::unavailable_panel();
        let sample = Sample::read(&mut self.sample, 2, s.timestamp, read);
        let Some(panel) = &sample.data else {
            // The built-in panel can be temporarily unavailable during a
            // display change or a slow WMI query. Keep the row disabled
            // until the provider returns fresh levels and a percentage.
            if self.detected {
                s.capabilities.push(channel);
            }
            return;
        };
        self.detected = true;
        let writable = enabled && panel.controllable;
        let cap = Capability {
            current: json!(panel.current),
            choices: panel.levels.iter().map(ToString::to_string).collect(),
            readable: true,
            verified: true,
            writable,
            restorable: writable && panel.current > 0,
            status: if writable {
                Status::Available
            } else {
                Status::ReadOnly
            },
            updated_at: sample.timestamp,
            ..channel
        };
        if writable {
            self.live = Some((cap.clone(), panel.clone()));
        }
        s.capabilities.push(cap);
    }

    pub(super) fn write(&mut self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        let (_, panel) = self
            .live
            .take()
            .filter(|(c, _)| c == cap)
            .ok_or_else(|| Failure::new(6, "Panel configuration changed"))?;
        let level = value
            .as_u64()
            .and_then(|v| u8::try_from(v).ok())
            .ok_or_else(|| Failure::new(2, "Invalid brightness"))?;
        self.sample = None;
        let confirmed = panel.set(level).map_err(|code| {
            Failure::new(
                code,
                match code {
                    6 => "Monitor or brightness changed. Preview again",
                    4 => "Could not access the monitor provider",
                    2 => "Unsupported brightness",
                    _ => "Cannot verify the new brightness",
                },
            )
        })?;
        self.sample = Some(Sample {
            started: Instant::now(),
            timestamp: crate::core::now_ms(),
            data: Some(confirmed),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn poll(panel: &mut Panel, timestamp: u64, level: Option<u8>) -> Vec<Capability> {
        let mut state = Snapshot {
            timestamp,
            ..Default::default()
        };
        state.device.kind = "laptop".into();
        panel.publish_with(&mut state, true, || level.map(Backlight::fixture));
        state.capabilities
    }

    #[test]
    fn missing_and_expired_readings_keep_only_a_disabled_row_until_recovery() {
        let mut panel = Panel::default();
        assert!(poll(&mut panel, 1, None).is_empty());
        panel.sample = None;
        let original = poll(&mut panel, 2, Some(50)).pop().unwrap();
        assert!(original.writable && original.verified);
        let cached = poll(&mut panel, 3, Some(75)).pop().unwrap();
        assert_eq!(cached.updated_at, 2);
        assert_eq!(cached.current, 50);

        panel.sample.as_mut().unwrap().started -= Duration::from_secs(3);
        let stale = poll(&mut panel, 4, None).pop().unwrap();
        assert_eq!(stale.id, original.id);
        assert_eq!(stale.status, Status::Unavailable);
        assert!(!stale.writable && !stale.readable && !stale.verified);
        assert!(stale.current.is_null() && stale.choices.is_empty());
        assert!(panel.live.is_none());
        assert_eq!(panel.write(&original, &json!(75)).unwrap_err().code, 6);

        panel.sample.as_mut().unwrap().started -= Duration::from_secs(3);
        let recovered = poll(&mut panel, 5, Some(75)).pop().unwrap();
        assert_eq!(recovered.id, original.id);
        assert_eq!(recovered.current, 75);
        assert_eq!(recovered.updated_at, 5);
        assert!(recovered.writable && recovered.verified);
    }
}
