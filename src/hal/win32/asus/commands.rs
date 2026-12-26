//! Firmware commands without a reliable current value.
//! DSTS is a capability check only. DEVS acknowledges receipt, not readback.
//! Endpoint IDs follow include/linux/platform_data/x86/asus-wmi.h and
//! G-Helper app/AsusACPI.cs.
use super::{Devs, Endpoint, Error, Interface, Mode, Policy, SET};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
enum Rail {
    Sustained = 0x0012_00a3,
    Slow = 0x0012_00a0,
    Fast = 0x0012_00c1,
    Apu = 0x0012_00b0,
    Platform = 0x0012_00b1,
    Boost = 0x0012_00c0,
    Temperature = 0x0012_00c2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limit {
    rail: Rail,
    min: u8,
    max: u8,
}

impl Limit {
    pub fn device(self) -> &'static str {
        match self.rail {
            Rail::Sustained => "ppt_pl1_spl",
            Rail::Slow => "ppt_pl2_sppt",
            Rail::Fast => "ppt_pl3_fppt",
            Rail::Apu => "ppt_apu_sppt",
            Rail::Platform => "ppt_platform_sppt",
            Rail::Boost => "nv_dynamic_boost",
            Rail::Temperature => "nv_temp_target",
        }
    }

    pub fn kind(self) -> &'static str {
        match self.rail {
            Rail::Boost => "gpu_power_limit",
            Rail::Temperature => "gpu_temperature_target",
            _ => "cpu_power_limit",
        }
    }

    pub fn bounds(self) -> (i64, i64) {
        (self.min.into(), self.max.into())
    }

    pub fn nvidia(self) -> bool {
        matches!(self.rail, Rail::Boost | Rail::Temperature)
    }

    // AC limits from Linux v6.19 drivers/platform/x86/asus-armoury.h.
    // Match the SMBIOS board code, never the retail family or the CPU.
    // No generic fallback, battery-power extrapolation or GPU TGP offsets.
    pub fn for_board(board: &str) -> Vec<Self> {
        let board = board.trim().to_ascii_uppercase();
        if !(5..=7).contains(&board.len()) || !board.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return vec![];
        }
        let family = if board.as_bytes()[1].is_ascii_digit() {
            &board[..5]
        } else if board.len() >= 6 {
            &board[..6]
        } else {
            return vec![];
        };
        use Rail::*;
        let mut limits = Vec::new();
        let mut add = |rail, min, max| limits.push(Self { rail, min, max });
        // Sustained and slow limits, optional fast and Dynamic Boost limits,
        // then availability of the 75..87 °C NVIDIA thermal target.
        let (pl1, pl2, pl3, boost, temperature) = match family {
            "GV302X" if board == "GV302XV" => ((15, 55), (25, 60), Some((35, 65)), None, true),
            "GA403U" if matches!(board.as_str(), "GA403UI" | "GA403UV") => {
                ((15, 80), (25, 80), Some((35, 80)), Some((5, 25)), true)
            }
            "GA403W" if matches!(board.as_str(), "GA403WM" | "GA403WR" | "GA403WW") => (
                (15, 80),
                (25, 80),
                Some((35, 80)),
                Some((0, if board == "GA403WM" { 15 } else { 25 })),
                true,
            ),
            "GU605C" if board == "GU605CR" => ((30, 85), (38, 110), None, Some((5, 20)), true),
            "GU605C" if board == "GU605CW" => ((45, 85), (56, 110), None, Some((5, 20)), true),
            "GV301Q" => ((15, 45), (65, 80), None, None, false),
            "GV301R" => ((15, 45), (25, 54), Some((35, 65)), None, true),
            "GU603Z" => ((25, 60), (25, 135), None, Some((5, 20)), true),
            "GU604V" => ((65, 120), (65, 150), None, Some((5, 25)), true),
            "GU605M" => ((28, 90), (28, 135), None, Some((5, 20)), true),
            "GV601V" => ((28, 110), (28, 135), None, Some((5, 20)), true),
            "GV601R" => ((15, 90), (35, 100), Some((35, 125)), Some((5, 25)), true),
            "GA401Q" | "G513I" => ((15, 80), (15, 80), None, None, false),
            "GA402R" => {
                add(Apu, 15, 80);
                add(Platform, 30, 115);
                return limits;
            }
            "GA402X" => ((15, 80), (25, 80), Some((35, 80)), None, true),
            "GA503Q" if board == "GA503QR" => ((15, 80), (65, 80), None, None, false),
            "GA503R" | "GA605W" => ((15, 80), (35, 80), Some((35, 80)), Some((5, 20)), true),
            "GX650P" => ((15, 130), (35, 130), Some((35, 135)), Some((5, 25)), true),
            "G513Q" if board == "G513QM" => ((15, 100), (15, 190), None, None, false),
            "G513Q" if board == "G513QY" => {
                add(Apu, 15, 100);
                add(Platform, 70, 190);
                return limits;
            }
            "G513R" => ((35, 90), (54, 100), Some((54, 125)), Some((5, 25)), true),
            "G614J" | "G634J" | "G834J" => ((28, 140), (28, 175), None, Some((5, 25)), true),
            "G615L" | "G835L" if matches!(board.as_str(), "G615LR" | "G835LR" | "G835LW") => {
                ((28, 175), (28, 175), None, Some((5, 25)), true)
            }
            "G713P" if board == "G713PV" => {
                ((30, 130), (65, 130), Some((65, 130)), Some((5, 25)), true)
            }
            "G733P" => ((30, 130), (65, 130), Some((65, 130)), Some((5, 25)), true),
            "G733C" => ((28, 170), (28, 175), None, Some((5, 25)), true),
            "G814J" => ((28, 140), (28, 140), None, Some((5, 25)), false),
            _ => return vec![],
        };
        add(Sustained, pl1.0, pl1.1);
        add(Slow, pl2.0, pl2.1);
        if let Some((min, max)) = pl3 {
            add(Fast, min, max);
        }
        if let Some((min, max)) = boost {
            add(Boost, min, max);
        }
        if temperature {
            add(Temperature, 75, 87);
        }
        limits
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    ChargeLimit,
    Power(Limit),
}

impl Command {
    fn endpoint(self) -> u32 {
        match self {
            Self::ChargeLimit => 0x0012_0057,
            Self::Power(limit) => limit.rail as u32,
        }
    }

    fn atk_only_request(self, value: u32) -> Option<[u32; 4]> {
        let accepted = match self {
            Self::ChargeLimit => matches!(value, 60 | 80 | 100),
            Self::Power(limit) => (u32::from(limit.min)..=u32::from(limit.max)).contains(&value),
        };
        accepted.then_some([SET, 8, self.endpoint(), value])
    }
}

impl Interface {
    pub fn thermal_policy(&self, m16: bool) -> Result<Option<Policy>, Error> {
        Policy::probe(
            self.status(Endpoint::Thermal)?,
            m16 && self.wmi_instance().is_none(),
            || self.status(Endpoint::VivoThermal),
        )
    }

    pub fn submit_thermal(
        &self,
        policy: Policy,
        preset: &str,
        started: Instant,
    ) -> Result<(), Error> {
        if !self.writable {
            return Err(Error::Denied);
        }
        let deadline = started + Duration::from_secs(1);
        // Recheck the exact endpoint and encoding that were reviewed.
        // A failed DEVS can still have taken effect. Never retry it.
        if Instant::now() >= deadline || self.thermal_policy(policy == Policy::M16)? != Some(policy)
        {
            return Err(Error::Changed);
        }
        let mode = Mode::select(preset, crate::hal::win32::power().ac).ok_or(Error::Changed)?;
        self.devs(Devs::Thermal(policy, mode), deadline)
    }

    pub fn supports(&self, command: Command) -> bool {
        matches!(self.payload(command.endpoint()), Ok(Some(_)))
    }

    pub fn submit(&self, command: Command, value: u32, started: Instant) -> Result<(), Error> {
        if !self.writable {
            return Err(Error::Denied);
        }
        let deadline = started + Duration::from_secs(1);
        let request = command.atk_only_request(value).ok_or(Error::Rejected)?;
        if !self.supports(command) || Instant::now() >= deadline {
            return Err(Error::Changed);
        }
        if self.issue(request)? != 1 {
            return Err(Error::Rejected);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_commands_have_no_arbitrary_payloads() {
        assert_eq!(
            Command::ChargeLimit.atk_only_request(80),
            Some([0x53564544, 8, 0x120057, 80])
        );
        assert!(Command::ChargeLimit.atk_only_request(79).is_none());
    }

    #[test]
    fn both_transports_use_the_encoding_for_the_probed_endpoint() {
        for (policy, endpoint, values) in [
            (Policy::Rog, 0x120075, [0, 1, 2]),
            (Policy::M16, 0x120075, [0, 1, 2]),
            (Policy::Vivo, 0x110019, [0, 2, 1]),
        ] {
            for (mode, value) in [Mode::Balanced, Mode::Turbo, Mode::Silent]
                .into_iter()
                .zip(values)
            {
                assert_eq!(
                    Devs::Thermal(policy, mode).request(),
                    [0x53564544, 8, endpoint, value]
                );
            }
        }
    }

    #[test]
    fn power_is_bounded_per_board_and_endpoint() {
        for board in [
            "GV302XA",
            "GU603H",
            "GU604",
            "ROG GV301RE",
            "GV301R-extra",
            "GA403UX",
        ] {
            assert!(Limit::for_board(board).is_empty());
        }
        for (board, bounds) in [
            ("gv301re", (15, 45)),
            ("GV302XV", (15, 55)),
            ("GU604VI", (65, 120)),
            ("GU603ZM", (25, 60)),
            ("G614JIR", (28, 140)),
        ] {
            let pl1 = Limit::for_board(board)[0];
            assert_eq!(pl1.bounds(), bounds);
            let command = Command::Power(pl1);
            assert_eq!(command.endpoint(), 0x1200a3);
            assert!(command.atk_only_request(bounds.0 as u32 - 1).is_none());
            assert!(command.atk_only_request(bounds.1 as u32).is_some());
            assert!(command.atk_only_request(bounds.1 as u32 + 1).is_none());
        }
    }
}
