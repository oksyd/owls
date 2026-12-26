//! ROG firmware preset selection, independent of the Windows transport.
//! Endpoint IDs follow asus-wmi.h. See G-Helper app/AsusACPI.cs,
//! SetPerformanceMode and SetVivoMode for the two encodings.

pub(crate) const DSTS_USER_BIOS: u32 = 0x0006_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Denied,
    Unavailable,
    Missing,
    InvalidReply,
    Rejected,
    Changed,
}

// GU603V is also used by the G16. Require an exact board code and a
// matching product token, including on systems with code-only SMBIOS data.
pub(crate) fn m16(model: &str, board: &str) -> bool {
    let board = board.trim().to_ascii_uppercase();
    if !matches!(
        board.as_str(),
        "GU603HE"
            | "GU603HM"
            | "GU603HR"
            | "GU603ZE"
            | "GU603ZM"
            | "GU603ZW"
            | "GU603ZX"
            | "GU604VI"
            | "GU604VV"
            | "GU604VZ"
            | "GU604VY"
    ) {
        return false;
    }
    let model = model.trim().to_ascii_uppercase();
    let parts = || model.split(|c: char| !c.is_ascii_alphanumeric());
    (model == board || parts().any(|name| name == "M16"))
        && parts().any(|name| name == board)
        && !parts().any(|name| name == "G16" || (name.starts_with("GU60") && name != board))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Policy {
    Rog,
    Vivo,
    M16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Balanced,
    Turbo,
    Silent,
}

impl Mode {
    pub(crate) fn select(name: &str, ac: Option<bool>) -> Option<Self> {
        match name {
            "balanced" => Some(Self::Balanced),
            "turbo" if ac == Some(true) => Some(Self::Turbo),
            "silent" => Some(Self::Silent),
            _ => None,
        }
    }
}

impl Policy {
    pub(crate) fn encode(self, mode: Mode) -> u32 {
        match (self, mode) {
            (_, Mode::Balanced) => 0,
            (Self::Vivo, Mode::Silent) | (Self::Rog | Self::M16, Mode::Turbo) => 1,
            (Self::Vivo, Mode::Turbo) | (Self::Rog | Self::M16, Mode::Silent) => 2,
        }
    }

    // A presence payload of 3 is common on M16 firmware. It does not
    // identify a selected mode. Never interpret it as a DEVS argument.
    fn advertised(status: u32) -> bool {
        matches!(status & !DSTS_USER_BIOS, 0x0001_0000..=0x0001_ffff)
    }

    // Only a completed, bounded ATK response can qualify for the M16
    // exception. An unsupported method (0xfffffffe) is not an empty reply.
    pub(crate) fn probe(
        standard: u32,
        allow_m16: bool,
        alternate: impl FnOnce() -> Result<u32, Error>,
    ) -> Result<Option<Self>, Error> {
        if Self::advertised(standard) {
            return Ok(Some(Self::Rog));
        }
        let other = alternate()?;
        if Self::advertised(other) {
            return Ok(Some(Self::Vivo));
        }
        if !matches!(standard, 0..=3 | 0xffff_fffe) || !matches!(other, 0 | 0xffff_fffe) {
            return Err(Error::InvalidReply);
        }
        Ok((allow_m16 && standard <= 3).then_some(Self::M16))
    }
}

// Only discovery may try another transport. Return the selected interface
// with its encoding so a write cannot combine readings from two drivers.
pub(crate) fn thermal_interface<T: Copy>(
    primary: T,
    alternate: impl FnOnce() -> Result<T, Error>,
    probe: impl Fn(T) -> Result<Option<Policy>, Error>,
) -> Result<Option<(T, Policy)>, Error> {
    let fallback = match probe(primary) {
        Ok(Some(Policy::M16)) => Some((primary, Policy::M16)),
        Ok(Some(policy)) => return Ok(Some((primary, policy))),
        Err(err @ (Error::Denied | Error::Rejected | Error::Changed)) => return Err(err),
        _ => None,
    };
    match alternate().and_then(|other| Ok(probe(other)?.map(|policy| (other, policy)))) {
        Ok(None) | Err(Error::Missing | Error::Unavailable) => Ok(fallback),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compatibility_requires_matching_m16_product_and_board() {
        assert!(m16("ROG_Zephyrus_M16_GU604VI", "GU604VI"));
        assert!(m16("ROG Zephyrus M16 GU603ZM_GU603ZM", "gu603zm"));
        assert!(m16("GU603HM", "GU603HM"));
        for (model, board) in [
            ("ROG Zephyrus G16 GU603VV", "GU603VV"),
            ("ROG Zephyrus G16 GU604VI", "GU604VI"),
            ("ROG Zephyrus M16 GU604VI", "GU604VZ"),
            ("ROG Zephyrus M16 GU604", "GU604"),
            ("ROG Zephyrus M16 GU604VX", "GU604VX"),
            ("ROG Zephyrus M16", "GU604VI"),
        ] {
            assert!(!m16(model, board));
        }
    }

    #[test]
    fn firmware_declarations_take_priority_over_board_defaults() {
        for status in [0x10000, 0x10003, 0x30003, 0x50003, 0x70003] {
            assert_eq!(
                Policy::probe(status, true, || panic!()),
                Ok(Some(Policy::Rog))
            );
            assert_eq!(
                Policy::probe(0, true, || Ok(status)),
                Ok(Some(Policy::Vivo))
            );
        }
        for status in [0, 1, 2, 3] {
            assert_eq!(Policy::probe(status, true, || Ok(0)), Ok(Some(Policy::M16)));
            assert_eq!(Policy::probe(status, false, || Ok(0)), Ok(None));
        }
        assert_eq!(Policy::probe(0xffff_fffe, true, || Ok(0)), Ok(None));
        for raw in [4, 0x20000, 0x40003, 0x90003, u32::MAX] {
            assert_eq!(Policy::probe(raw, true, || Ok(0)), Err(Error::InvalidReply));
            assert_eq!(Policy::probe(0, true, || Ok(raw)), Err(Error::InvalidReply));
        }
        assert_eq!(
            Policy::probe(0, true, || Err(Error::Denied)),
            Err(Error::Denied)
        );
    }

    #[test]
    fn prefer_reported_modes_and_never_retry_a_denial() {
        let choose = |atk, wmi| {
            thermal_interface(
                "atk",
                || Ok("wmi"),
                |bus| if bus == "atk" { atk } else { wmi },
            )
        };
        let compat = Ok(Some(Policy::M16));
        let rog = Ok(Some(Policy::Rog));
        let vivo = Ok(Some(Policy::Vivo));
        assert_eq!(
            thermal_interface("atk", || panic!(), |_| rog),
            Ok(Some(("atk", Policy::Rog)))
        );
        assert_eq!(choose(compat, vivo), Ok(Some(("wmi", Policy::Vivo))));
        assert_eq!(
            choose(Err(Error::Unavailable), rog),
            Ok(Some(("wmi", Policy::Rog)))
        );
        assert_eq!(choose(Ok(None), Ok(None)), Ok(None));
        for err in [Error::Denied, Error::Rejected, Error::Changed] {
            assert_eq!(
                thermal_interface("atk", || panic!(), |_| Err(err)),
                Err(err)
            );
        }
        for err in [Error::Denied, Error::InvalidReply] {
            assert_eq!(choose(compat, Err(err)), Err(err));
            assert_eq!(thermal_interface("atk", || Err(err), |_| compat), Err(err));
        }
        for err in [Error::Missing, Error::Unavailable] {
            let expected = Ok(Some(("atk", Policy::M16)));
            assert_eq!(choose(compat, Err(err)), expected);
            assert_eq!(thermal_interface("atk", || Err(err), |_| compat), expected);
        }
    }

    #[test]
    fn turbo_requires_ac_for_both_encodings() {
        for ac in [None, Some(false), Some(true)] {
            assert_eq!(Mode::select("silent", ac), Some(Mode::Silent));
            assert_eq!(Mode::select("balanced", ac), Some(Mode::Balanced));
            assert_eq!(Mode::select("turbo", ac).is_some(), ac == Some(true));
            assert_eq!(Mode::select("manual", ac), None);
        }
        for policy in [Policy::Rog, Policy::M16, Policy::Vivo] {
            let args = [Mode::Balanced, Mode::Turbo, Mode::Silent].map(|mode| policy.encode(mode));
            assert_eq!(
                args,
                if policy == Policy::Vivo {
                    [0, 2, 1]
                } else {
                    [0, 1, 2]
                }
            );
        }
    }
}
