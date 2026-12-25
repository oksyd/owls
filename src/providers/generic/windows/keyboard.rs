use super::{firmware, graphics};
use crate::{
    core::{Capability, Failure, Snapshot, Status},
    hal::win32::{
        self, devices,
        thinkpad_light::{Error, Model},
    },
};
use serde_json::{Value, json};

pub(super) struct Control {
    cap: Capability,
    model: Model,
    machine: [String; 3],
    driver: (String, String),
    previous: u32,
}

pub(super) fn publish(state: &mut Snapshot, allow: bool) -> Option<Control> {
    if !firmware::thinkpad(state) {
        return None;
    }
    let model = Model::identify(&state.device.model)?;
    let mut drivers = state.capabilities.iter().filter(|c| {
        c.kind == "system_driver" && c.controller.eq_ignore_ascii_case("Lenovo PM Device")
    });
    let driver = drivers.next()?;
    if !driver.verified || !driver.readable || drivers.next().is_some() {
        return None;
    }
    let driver = (driver.device.clone(), driver.current.as_str()?.to_owned());
    let (previous, writable) = match model.read(allow) {
        Ok(v) => (v, allow),
        Err(_) if allow => (model.read(false).ok()?, false),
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
    writable.then(|| Control {
        cap,
        model,
        machine: [
            state.device.model.clone(),
            state.motherboard.model.clone(),
            state.motherboard.bios.clone(),
        ],
        driver,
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
        let id = win32::identity();
        let machine = [id.model, id.board_model, id.bios].map(Option::unwrap_or_default);
        let devices = devices::management();
        let mut matches = devices
            .iter()
            .filter(|d| d.name.eq_ignore_ascii_case("Lenovo PM Device"));
        let live = matches.next().ok_or_else(graphics::unsupported)?;
        if machine != self.machine
            || matches.next().is_some()
            || live.state != devices::State::Started
            || self.driver.0 != format!("driver-{}", live.key)
            || self.driver.1 != live.version
        {
            return Err(Failure::new(
                6,
                "ThinkPad or power driver changed. Probe again",
            ));
        }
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
