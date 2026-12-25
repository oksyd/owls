use super::Inventory;
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::win32::brightness::Backlight,
};
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct Panel {
    samples: Inventory<Option<Backlight>>,
    live: Option<(Capability, Backlight)>,
    confirmed: Option<Backlight>,
}

impl Panel {
    pub(super) fn publish(&mut self, s: &mut Snapshot, enabled: bool) {
        self.live = None;
        if s.device.kind != "laptop" {
            return;
        }
        let Some(panel) = self
            .confirmed
            .take()
            .or_else(|| self.samples.refresh(2, Backlight::read)?.clone())
        else {
            return;
        };
        let writable = enabled && panel.controllable;
        let cap = Capability {
            id: "windows.internal.brightness".into(),
            kind: "display_brightness".into(),
            device: "internal".into(),
            controller: "Windows".into(),
            source: "WmiMonitorBrightness".into(),
            current: json!(panel.current),
            unit: "%".into(),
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
            updated_at: s.timestamp,
            ..Default::default()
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
