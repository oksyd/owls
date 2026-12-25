//! Lenovo BIOS Settings Dictionary: GraphicsDevice=SwitchableGfx exposes
//! both adapters, DiscreteGfx exposes just the dGPU on the next boot.
use super::super::graphics::Cards;
use super::{BiosItem, Linux};
use std::{
    io,
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Switch {
    setting: BiosItem,
    boot_display: Option<BiosItem>,
    cards: Option<Cards>,
    machine: [String; 4],
    ac: Option<bool>,
    pending: Option<bool>,
}

pub(crate) enum Error {
    Conflict(&'static str),
    Denied,
    Write,
    Unverified,
    Pending,
}

impl Switch {
    pub(crate) fn probe(kernel: &Linux, attributes: &[BiosItem], ac: Option<bool>) -> Option<Self> {
        let setting = attributes
            .iter()
            .find(|v| v.key == "GraphicsDevice")?
            .clone();
        let boot_display = attributes
            .iter()
            .find(|v| v.key == "BootDisplayDevice")
            .cloned();
        let machine = kernel.identity();
        let machine = [
            machine.vendor,
            machine.model,
            machine.board_model,
            machine.bios,
        ]
        .map(Option::unwrap_or_default);
        Some(Self {
            setting,
            boot_display,
            machine,
            ac,
            pending: kernel.thinkpad_pending(),
            cards: Cards::load(kernel),
        })
    }

    fn sample(kernel: &Linux) -> Option<Self> {
        Self::probe(kernel, &kernel.graphics_bios(), kernel.power().0)
    }

    pub(crate) fn mode(&self) -> Option<&'static str> {
        match self.setting.value.as_str() {
            "SwitchableGfx" => Some("hybrid"),
            "DiscreteGfx" => Some("discrete"),
            _ => None,
        }
    }

    pub(crate) fn verified(&self) -> bool {
        self.setting.verified
            && self.machine.iter().all(|s| !s.is_empty())
            && self
                .boot_display
                .as_ref()
                .is_some_and(|v| v.verified && v.value == "LCD")
            && self.pending == Some(false)
            && self.mode().is_some_and(|mode| {
                let required = if mode == "discrete" { 1 } else { 2 };
                self.cards
                    .as_ref()
                    .is_some_and(|cards| cards.count() == required && cards.roles(mode).is_some())
            })
    }

    pub(crate) fn writable(&self) -> bool {
        self.verified() && self.setting.writable
    }

    pub(crate) fn verified_route(&self, kernel: &Linux) -> bool {
        self.verified()
            && Self::sample(kernel).as_ref() == Some(self)
            && self.mode().is_some_and(|mode| {
                self.cards
                    .as_ref()
                    .is_some_and(|cards| cards.route(kernel, mode, false).is_ok())
            })
    }

    pub(crate) fn request(&self, kernel: &Linux, desired: &str, write: bool) -> Result<(), Error> {
        let start = Instant::now();
        if !self.writable() {
            return Err(Error::Denied);
        }
        let mode = self.mode().ok_or(Error::Unverified)?;
        let value = match desired {
            "hybrid" => "SwitchableGfx",
            "discrete" => "DiscreteGfx",
            _ => return Err(Error::Conflict("Unsupported ThinkPad graphics mode")),
        };
        if mode == desired {
            return Ok(());
        }
        if self.ac != Some(true) {
            return Err(Error::Conflict(
                "Connect AC power before changing the ThinkPad graphics mode",
            ));
        }
        let cards = self.cards.as_ref().ok_or(Error::Unverified)?;
        let (owner, panel) = cards
            .preflight(kernel, mode, desired, start, || {
                Self::sample(kernel).as_ref() == Some(self)
            })
            .map_err(Error::Conflict)?;
        if !write {
            return Ok(());
        }
        self.setting
            .stage(kernel, value, Some(start + Duration::from_secs(1)))
            .map_err(|e| match e.kind() {
                io::ErrorKind::PermissionDenied => Error::Denied,
                io::ErrorKind::WouldBlock => Error::Conflict("ThinkPad graphics control changed"),
                _ => Error::Write,
            })?;
        // This is a staged BIOS setting. The driver's global pending flag
        // acknowledges the request but cannot prove the new physical route.
        for _ in 0..10 {
            if kernel.thinkpad_pending() == Some(true) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(next) = Self::sample(kernel)
            && next.pending == Some(true)
            && next.setting.verified
            && next.setting.identity == self.setting.identity
            && (next.setting.value == value || next.setting.value == self.setting.value)
            && next.machine == self.machine
            && next.cards == self.cards
            && next
                .boot_display
                .as_ref()
                .is_some_and(|v| v.verified && v.value == "LCD")
            && cards.panel(kernel, owner).as_ref() == Some(&panel)
        {
            return Err(Error::Pending);
        }
        Err(Error::Unverified)
    }
}
