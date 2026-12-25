//! ASUS notebook graphics. The only write targets are the two documented
//! firmware switches. Never unbind a driver, rescan PCI, or change DRM state.

use super::super::graphics::Cards;
use super::{Attribute, Interfaces, Linux};
use std::{
    io, thread,
    time::{Duration, Instant},
};

const CHANNELS: [&str; 4] = [
    "gpu_mux_mode",
    "dgpu_disable",
    "egpu_enable",
    "egpu_connected",
];

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Switch {
    mux: Option<Attribute>,
    disable: Option<Attribute>,
    external: Vec<Attribute>,
    pending: Option<bool>,
    ac: Option<bool>,
    malformed: bool,
    cards: Option<Cards>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Conflict(&'static str),
    Denied,
    Write,
    Readback,
    Pending,
}
use Error::Conflict;

impl Switch {
    pub(crate) fn probe(
        interfaces: &Interfaces<'_>,
        attrs: &[Attribute],
        ac: Option<bool>,
    ) -> Option<Self> {
        let get = |name| attrs.iter().find(|a| a.name == name).cloned();
        let mux = get(CHANNELS[0]);
        let disable = get(CHANNELS[1]);
        let source = mux.as_ref().or(disable.as_ref())?.source;
        let external = [get(CHANNELS[2]), get(CHANNELS[3])]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let pending = interfaces.pending_reboot();
        let malformed = (interfaces.armoury.is_some() && pending.is_none())
            || CHANNELS.iter().any(|name| {
                let Some((driver, path)) = interfaces.resolve(name) else {
                    return false;
                };
                match attrs.iter().find(|a| a.name == *name) {
                    Some(a) => {
                        a.path.canonicalize().ok().as_ref() != Some(&a.path)
                            || a.current.is_none()
                            || (matches!(*name, "gpu_mux_mode" | "dgpu_disable")
                                && (source != driver
                                    || !matches!(a.current, Some(0 | 1))
                                    || (driver == "asus-armoury" && a.choices != [0, 1])))
                    }
                    None if driver == "asus-armoury" => true,
                    None => !matches!(path.try_exists(), Ok(false)) || path.is_symlink(),
                }
            });
        Some(Self {
            mux,
            disable,
            external,
            pending,
            ac,
            malformed,
            cards: Cards::load(interfaces.kernel),
        })
    }

    fn sample(kernel: &Linux) -> Option<Self> {
        let interfaces = Interfaces::new(kernel);
        let attrs = CHANNELS
            .iter()
            .filter_map(|name| interfaces.attribute(name, false))
            .collect::<Vec<_>>();
        Self::probe(&interfaces, &attrs, kernel.power().0)
    }

    pub(crate) fn controller(&self) -> &'static str {
        if let Some(attr) = self.mux.as_ref().or(self.disable.as_ref()) {
            attr.source
        } else {
            "asus-nb-wmi"
        }
    }

    pub(crate) fn blocked(&self) -> bool {
        self.pending == Some(true) || self.external.iter().any(|attr| attr.current != Some(0))
    }

    pub(crate) fn mode(&self) -> Option<&'static str> {
        let mux = match self.mux.as_ref() {
            Some(a) => a.current?,
            None => 1, // MUX-less hybrid platform, also checked against actual DRM owners
        };
        let disabled = match self.disable.as_ref() {
            Some(a) => a.current?,
            None => 0,
        };
        match (mux, disabled) {
            (1, 0) => Some("hybrid"),
            (1, 1) => Some("eco"),
            (0, 0) => Some("discrete"),
            _ => None,
        }
    }

    pub(crate) fn verified(&self) -> bool {
        !self.malformed
            && !self.blocked()
            && self.mode().is_some_and(|mode| {
                self.cards
                    .as_ref()
                    .is_some_and(|cards| cards.roles(mode).is_some())
            })
    }

    pub(crate) fn writable(&self) -> bool {
        let permitted = |attr: &Option<Attribute>| attr.as_ref().is_some_and(|a| a.permitted);
        match self.mode() {
            Some("eco") => permitted(&self.disable),
            Some("discrete") => permitted(&self.mux),
            Some("hybrid") => permitted(&self.disable) || permitted(&self.mux),
            _ => false,
        }
    }

    pub(crate) fn modes(&self) -> Vec<String> {
        let mut result = vec![];
        if self.disable.is_some() {
            result.push("eco".into());
        }
        result.push("hybrid".into());
        if self.mux.is_some() {
            result.push("discrete".into());
        }
        result
    }

    fn command(&self, mode: &str, desired: &str) -> Result<(&Attribute, u32), Error> {
        let (attr, value) = match (mode, desired) {
            ("hybrid", "eco") => (&self.disable, 1),
            ("eco", "hybrid") => (&self.disable, 0),
            ("hybrid", "discrete") => (&self.mux, 0),
            ("discrete", "hybrid") => (&self.mux, 1),
            _ => {
                return Err(Conflict(
                    "Switch to Hybrid before changing between Eco and Discrete",
                ));
            }
        };
        let attr = attr
            .as_ref()
            .ok_or(Conflict("Required firmware control is unavailable"))?;
        if !attr.permitted {
            return Err(Error::Denied);
        }
        Ok((attr, value))
    }

    pub(crate) fn verified_route(&self, kernel: &Linux) -> bool {
        self.verified()
            && Self::sample(kernel).as_ref() == Some(self)
            && self.mode().is_some_and(|mode| {
                self.cards
                    .as_ref()
                    .is_some_and(|cards| cards.route(kernel, mode, mode == "eco").is_ok())
            })
    }

    pub(crate) fn request(
        &self,
        kernel: &Linux,
        desired: &str,
        write: bool,
        start: Instant,
    ) -> Result<(), Error> {
        if !self.verified() {
            return Err(Conflict(
                "ASUS graphics state is unverified or pending reboot",
            ));
        }
        let mode = self
            .mode()
            .ok_or(Conflict("Conflicting MUX and discrete GPU state"))?;
        if desired == mode {
            return Ok(());
        }
        let (channel, value) = self.command(mode, desired)?;
        let mux = channel.name == "gpu_mux_mode";
        let ac = self.ac.ok_or(Conflict("Power source unavailable"))?;
        if mux && !ac {
            return Err(Conflict("Connect external power before changing the MUX"));
        }
        let cards = self
            .cards
            .as_ref()
            .ok_or(Conflict("Cannot verify GPU identities"))?;
        let (owner, panel) = cards
            .preflight(kernel, mode, desired, start, || {
                Self::sample(kernel).as_ref() == Some(self)
            })
            .map_err(Conflict)?;
        if !write {
            return Ok(());
        }
        channel
            .send(kernel, value, Some(start + Duration::from_secs(1)))
            .map_err(|err| match err.kind() {
                io::ErrorKind::PermissionDenied => Error::Denied,
                io::ErrorKind::WouldBlock | io::ErrorKind::ResourceBusy => {
                    Conflict("Graphics controller changed or is busy")
                }
                _ => Error::Write,
            })?;
        // Armoury sets pending_reboot on acceptance. On older WMI the only
        // available acknowledgement is a readback of the new next-boot mode.
        if mux {
            let after = Self::sample(kernel).ok_or(Error::Readback)?;
            if after.malformed
                || after.disable != self.disable
                || after.external != self.external
                || after.cards != self.cards
                || cards.panel(kernel, owner).as_ref() != Some(&panel)
                || after.mux.as_ref().map(|a| a.identity) != Some(channel.identity)
                || !(after.pending == Some(true) || after.mode() == Some(desired))
            {
                return Err(Error::Readback);
            }
            return Err(Error::Pending);
        }
        // Firmware may remove or enumerate the PCI function asynchronously.
        // Observe it only. Never force a rescan, a driver attach or a wakeup.
        for attempt in 0..21 {
            if start.elapsed() >= Duration::from_millis(1700) {
                break;
            }
            if attempt > 0 {
                thread::sleep(Duration::from_millis(50));
            }
            if let Some(after) = Self::sample(kernel)
                && after.mode() == Some(desired)
                && after.verified()
                && after.mux == self.mux
                && after.external == self.external
                && after.disable.as_ref().map(|a| a.identity) == Some(channel.identity)
                && let Some(next) = &after.cards
                && cards.compatible(next, owner)
                && next.panel(kernel, owner).as_ref() == Some(&panel)
                && next.roles(desired).is_some_and(|(primary, gpu)| {
                    primary == owner
                        && gpu.is_none_or(|id| {
                            matches!(
                                (desired, next.runtime(id).as_deref()),
                                (_, Some("suspended")) | ("hybrid", Some("active"))
                            )
                        })
                })
            {
                return Ok(());
            }
        }
        Err(Error::Readback)
    }
}
