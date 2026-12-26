use super::{graphics, thinkpad::Binding};
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::win32::thinkpad_light::{Error, Model},
};
use serde_json::{Value, json};

pub(super) struct Control {
    cap: Capability,
    model: Model,
    binding: Binding,
    previous: u32,
}

pub(super) fn publish(state: &mut Snapshot, allow: bool) -> Option<Control> {
    let binding = Binding::detect(state)?;
    let name = &state.device.model;
    let ((model, previous), writable) = match Model::read(name, allow) {
        Ok(v) => (v, allow),
        Err(_) if allow => (Model::read(name, false).ok()?, false),
        Err(_) => return None,
    };
    let cap = Capability {
        id: "lenovo.keyboard.backlight".into(),
        device: "keyboard".into(),
        controller: "Lenovo PM Device".into(),
        source: "IBMPMDRV MLCG".into(),
        kind: "keyboard_backlight".into(),
        current: json!(previous),
        readable: true,
        verified: true,
        writable,
        restorable: writable,
        status: if writable {
            Status::Available
        } else {
            Status::ReadOnly
        },
        min: Some(0),
        max: Some(2),
        step: Some(1),
        updated_at: state.timestamp,
        ..Default::default()
    };
    state.capabilities.push(cap.clone());
    writable.then_some(Control {
        cap,
        model,
        binding,
        previous,
    })
}

impl Control {
    pub(super) fn write(self, cap: &Capability, value: &Value) -> Result<(), Failure> {
        if *cap != self.cap {
            return Err(graphics::unsupported());
        }
        let level = value
            .as_u64()
            .filter(|v| *v <= 2)
            .ok_or_else(graphics::unsupported)? as u32;
        self.binding.check()?;
        self.model
            .apply(self.previous, level)
            .map_err(|reason| match reason {
                Error::Unavailable => graphics::unsupported(),
                Error::Changed => Failure::new(6, "Keyboard lighting changed. Preview again"),
                Error::Uncertain => {
                    Failure::new(12, "Cannot verify the ThinkPad keyboard backlight")
                }
            })
    }
}
