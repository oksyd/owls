//! Narrow native interfaces used by Owls providers. Neither user commands
//! nor protocol paths are forwarded to the OS.

pub(crate) mod aura;
pub(crate) mod journal;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(any(windows, test))]
pub(crate) mod rog;
#[cfg(any(target_os = "linux", windows, test))]
mod smbios;
#[cfg(any(target_os = "linux", windows))]
mod storage;
#[cfg(windows)]
pub mod win32;

/// Some Flow and Zephyrus systems only report a product code. Require the
/// board and product to agree. This never implies support for a given feature.
pub(crate) fn rog_product_code(model: &str, board: &str) -> bool {
    let board = board.trim().to_ascii_uppercase();
    let Some(series) = board.get(..5) else {
        return false;
    };
    matches!(
        series,
        "GV301"
            | "GV302"
            | "GV601"
            | "GZ301"
            | "GZ302"
            | "GA401"
            | "GA402"
            | "GA403"
            | "GA503"
            | "GA605"
            | "GU603"
            | "GU604"
            | "GU605"
    ) && board.len() <= 9
        && board[5..].bytes().all(|b| b.is_ascii_alphanumeric())
        && model
            .trim()
            .split('_')
            .next()
            .is_some_and(|part| part.eq_ignore_ascii_case(&board))
}

/// An Aura report alone cannot distinguish white and RGB keyboards on
/// the 2021 M16. Other product lines use their own controller checks.
pub(crate) fn m16_keyboard_rgb(board: &str) -> Option<bool> {
    match board.trim().to_ascii_uppercase().get(..6)? {
        "GU603H" => Some(false),
        "GU603Z" | "GU604V" => Some(true),
        _ => None,
    }
}

#[derive(Clone, Debug, Default)]
pub struct Identity {
    pub vendor: Option<String>,
    pub model: Option<String>,
    pub chassis: Option<u8>,
    pub board_vendor: Option<String>,
    pub board_model: Option<String>,
    pub board_revision: Option<String>,
    pub bios: Option<String>,
    pub cpu: Option<String>,
    pub cores: Option<usize>,
    pub threads: Option<usize>,
    pub modules: Vec<crate::core::MemoryModule>,
    pub kernel: Option<String>,
}

impl Identity {
    /// Lenovo's Type 1 product name is often the machine type and model
    /// number. Its version contains the family and generation.
    fn thinkpad_version(&mut self, version: Option<String>) {
        let Some(name) = version.filter(|value| {
            value
                .split_whitespace()
                .next()
                .is_some_and(|v| v.eq_ignore_ascii_case("thinkpad"))
        }) else {
            return;
        };
        if self
            .vendor
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("lenovo"))
        {
            self.model = Some(match self.model.take() {
                Some(code) if !code.to_ascii_lowercase().starts_with("thinkpad") => {
                    format!("{name} ({code})")
                }
                Some(model) => model,
                None => name,
            });
        }
    }
}

/// Cumulative system time. The unit can be ticks or FILETIME intervals.
#[derive(Clone, Copy, Debug, Default)]
pub struct CpuTime {
    pub total: u64,
    pub idle: u64,
}

impl CpuTime {
    /// No reading is available on the first poll, a counter reset, or if
    /// there has been no scheduler tick since the last observation.
    pub fn utilization(self, previous: Option<Self>) -> Option<f64> {
        let previous = previous?;
        let total = self.total.checked_sub(previous.total)?;
        let idle = self.idle.checked_sub(previous.idle)?;
        let busy = total.checked_sub(idle)?;
        if total == 0 {
            return None;
        }
        Some(busy as f64 * 100.0 / total as f64)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Memory {
    pub total_bytes: u64,
    pub available_bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_ambiguous_2021_m16_keyboards_to_brightness() {
        for board in ["GU603HE", " gu603hm ", "GU603HR"] {
            assert_eq!(m16_keyboard_rgb(board), Some(false));
        }
        for board in ["GU603ZM", "GU604VI"] {
            assert_eq!(m16_keyboard_rgb(board), Some(true));
        }
        for board in ["", "GU603", "GU603VV"] {
            assert_eq!(m16_keyboard_rgb(board), None);
        }
    }

    #[test]
    fn cpu_samples_use_deltas_and_handle_reset() {
        let last = CpuTime {
            total: 15,
            idle: 12,
        };
        let next = CpuTime {
            total: 25,
            idle: 18,
        };
        assert_eq!(last.utilization(None), None);
        assert_eq!(last.utilization(Some(last)), None);
        assert_eq!(last.utilization(Some(next)), None);
        assert_eq!(next.utilization(Some(last)), Some(40.0));
    }
}
