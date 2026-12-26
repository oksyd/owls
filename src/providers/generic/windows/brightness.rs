use super::Inventory;
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::win32::brightness::Backlight,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Panel {
    samples: Inventory<Option<Backlight>>,
    live: Option<(Capability, Backlight)>,
    confirmed: Option<Backlight>,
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
        read: impl FnOnce() -> Option<Backlight> + Send + 'static,
    ) {
        self.live = None;
        if s.device.kind != "laptop" {
            self.samples.invalidate();
            self.confirmed = None;
            self.detected = false;
            return;
        }
        let channel = crate::providers::generic::unavailable_panel();
        let sample = self
            .confirmed
            .take()
            .map(|panel| (Instant::now(), panel))
            .or_else(|| {
                let (time, result) =
                    self.samples
                        .refresh_with_grace(2, Duration::from_millis(80), read)?;
                Some((time, result.clone()?))
            });
        let Some((sampled, panel)) = sample else {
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
            updated_at: s
                .timestamp
                .saturating_sub(sampled.elapsed().as_millis() as u64),
            ..channel
        };
        if writable {
            self.live = Some((cap.clone(), panel));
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
        self.samples.invalidate();
        self.confirmed = Some(panel.set(level).map_err(|code| {
            Failure::new(
                code,
                match code {
                    6 => "Monitor or brightness changed. Preview again",
                    4 => "Could not access the monitor provider",
                    2 => "Unsupported brightness",
                    _ => "Cannot verify the new brightness",
                },
            )
        })?);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn poll(panel: &mut Panel) -> Vec<Capability> {
        let mut state = Snapshot::default();
        state.device.kind = "laptop".into();
        panel.publish_with(&mut state, true, || None);
        state.capabilities
    }

    #[test]
    fn a_completed_scan_can_be_replaced_on_the_same_two_second_poll() {
        let now = Instant::now();
        let previous = now - Duration::from_millis(2100);
        let (tx, rx) = mpsc::channel();
        tx.send(50).unwrap();
        let mut samples = Inventory {
            started: Some(previous),
            pending: Some(rx),
            data: Some((now - Duration::from_millis(4200), 25)),
        };
        // Keep the next scan pending so we can observe both generations.
        let (release, wait) = mpsc::channel();
        assert_eq!(
            samples.refresh(2, move || wait.recv().unwrap_or_default()),
            Some(&50)
        );
        assert!(samples.started.unwrap() >= now);
        assert!(samples.pending.is_some());
        release.send(75).unwrap();
    }

    #[test]
    fn missing_and_expired_readings_keep_only_a_disabled_row_until_recovery() {
        let mut panel = Panel::default();
        assert!(poll(&mut panel).is_empty());
        panel.confirmed = Some(Backlight::fixture(50));
        let original = poll(&mut panel).pop().unwrap();
        assert!(original.writable && original.verified);

        let now = Instant::now();
        let (tx, rx) = mpsc::channel();
        panel.samples = Inventory {
            started: Some(now),
            pending: Some(rx),
            data: Some((now - Duration::from_secs(5), Some(Backlight::fixture(25)))),
        };
        let stale = poll(&mut panel).pop().unwrap();
        assert_eq!(stale.id, original.id);
        assert_eq!(stale.status, Status::Unavailable);
        assert!(!stale.writable && !stale.readable && !stale.verified);
        assert!(stale.current.is_null() && stale.choices.is_empty());
        assert!(panel.live.is_none());
        assert_eq!(panel.write(&original, &json!(75)).unwrap_err().code, 6);

        tx.send(None).unwrap();
        assert_eq!(poll(&mut panel), [stale]);
        panel.samples.data = Some((Instant::now(), Some(Backlight::fixture(75))));
        let recovered = poll(&mut panel).pop().unwrap();
        assert_eq!(recovered.id, original.id);
        assert_eq!(recovered.current, 75);
        assert!(recovered.writable && recovered.verified);
    }
}
