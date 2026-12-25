//! The only data allowed into a share card. No serialization of the snapshot,
//! identifiers, sensor readings, process lists, service messages or logs.
use super::{Flyout, ShareOptions};
use crate::core::{MemoryModule, MemoryProfile, Snapshot};
use std::fmt::Write;

mod draw;
pub use draw::preview;
#[cfg(test)]
mod tests;

const MISSING: &str = "—";
const GIB: u64 = 1 << 30;

#[derive(Debug, PartialEq, Eq)]
struct Stat {
    title: String,
    detail: String,
    value: String,
}

#[derive(Debug, PartialEq, Eq)]
struct Row {
    icon: &'static str,
    key: &'static str,
    value: String,
}

impl Row {
    fn new(icon: &'static str, key: &'static str, value: String) -> Self {
        Self {
            icon,
            key,
            value: present(value),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Card {
    title: &'static str,
    dark: bool,
    pub(super) memory: bool,
    stats: [Stat; 2],
    rows: [Row; 5],
    annotation: &'static str,
    slots: Vec<(String, bool)>,
    footer: &'static str,
    bios: String,
}

fn clean(value: &str) -> String {
    let value: String = value.chars().take(128)
        .filter(|c| !c.is_control() && !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FFFE}' | '\u{FFFF}'))
        .collect();
    let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    // Firmware and driver strings can be customized. Reject obvious paths
    // and network/asset identifiers even inside an otherwise allowed field.
    if value.split_whitespace().any(|part| {
        let token = part.trim_matches(['[', ']', '{', '}', '(', ')', ',']);
        let groups = |separator, sizes: &[usize]| {
            token
                .split(separator)
                .map(str::len)
                .eq(sizes.iter().copied())
                && token
                    .chars()
                    .all(|c| c == separator || c.is_ascii_hexdigit())
        };
        token.contains('\\')
            || token.starts_with('/')
            || token.contains("://")
            || token.parse::<std::net::IpAddr>().is_ok()
            || groups(':', &[2; 6])
            || groups('-', &[2; 6])
            || groups('-', &[8, 4, 4, 4, 12])
    }) {
        return String::new();
    }
    match value.to_ascii_lowercase().as_str() {
        "unknown"
        | "n/a"
        | "none"
        | "default string"
        | "to be filled by o.e.m."
        | "not specified" => String::new(),
        _ => value,
    }
}

fn present(value: String) -> String {
    if value.is_empty() {
        MISSING.to_owned()
    } else {
        value
    }
}

fn join(parts: &[&str]) -> String {
    parts
        .iter()
        .copied()
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn size(bytes: u64, scale: u64, unit: &str) -> String {
    let n = bytes as f64 / scale as f64;
    let n = format!("{n:.1}");
    format!("{} {unit}", n.trim_end_matches(".0"))
}

fn memory_size(bytes: u64) -> String {
    if bytes < GIB {
        size(bytes, 1 << 20, "MB")
    } else {
        size(bytes, GIB, "GB")
    }
}

fn uniform<'a, T: PartialEq>(
    modules: &[&'a MemoryModule],
    get: impl Fn(&'a MemoryModule) -> T,
) -> Option<T> {
    let value = get(modules.first()?);
    modules
        .iter()
        .skip(1)
        .all(|m| get(m) == value)
        .then_some(value)
}

fn common_profile<'a>(modules: &[&'a MemoryModule]) -> Option<&'a MemoryProfile> {
    modules.first()?.profiles.iter().find(|p| {
        (p.name.starts_with("EXPO ") || p.name.starts_with("XMP "))
            && p.speed_mts > 0
            && modules.iter().all(|m| m.profiles.contains(p))
    })
}

fn slot_label(slot: &str) -> String {
    let name = clean(slot);
    let upper = name.to_ascii_uppercase();
    let short = upper
        .trim_start_matches("DIMM")
        .trim_start_matches([' ', '_', '-']);
    if matches!(short.as_bytes(), [b'A'..=b'Z', b'0'..=b'9']) {
        return short.into();
    }
    name
}

fn storage(s: &Snapshot) -> String {
    let Some(disk) = s.storage.first() else {
        return String::new();
    };
    let model = clean(&disk.model);
    let capacity = disk
        .size_bytes
        .filter(|n| *n > 0)
        .map(|bytes| {
            if bytes >= 999_500_000_000 {
                size(bytes, 1_000_000_000_000, "TB")
            } else {
                size(bytes, 1_000_000_000, "GB")
            }
        })
        .unwrap_or_default();
    let mut value = if !capacity.is_empty()
        && model
            .to_uppercase()
            .replace(' ', "")
            .contains(&capacity.replace(' ', ""))
    {
        model
    } else {
        join(&[&model, &capacity])
    };
    if s.storage.len() > 1 {
        write!(value, " +{}", s.storage.len() - 1).unwrap();
    }
    value
}

// Do not rely on enumeration order or wake an adapter to decide which GPU to show.
fn adapter_index(s: &Snapshot, selected: &str) -> Option<usize> {
    if !selected.is_empty()
        && let Some(index) = s.gpu.iter().position(|g| g.id == selected)
    {
        return Some(index);
    }
    s.gpu
        .iter()
        .enumerate()
        .max_by_key(|(_, g)| {
            (
                g.id.starts_with("dgpu") || g.vendor.eq_ignore_ascii_case("NVIDIA"),
                g.vram_bytes.unwrap_or(0),
            )
        })
        .map(|(i, _)| i)
}

fn specifications(sticks: &[&MemoryModule], zh: bool) -> (Row, Row) {
    let tr = |cn: &'static str, en: &'static str| if zh { cn } else { en };
    if let Some(p) = common_profile(sticks) {
        let voltage = p
            .voltage_mv
            .map(|mv| {
                let v = format!("{:.3}", f64::from(mv) / 1000.);
                format!("{} V", v.trim_end_matches('0').trim_end_matches('.'))
            })
            .unwrap_or_default();
        let timing = match p.timings.as_slice() {
            [cl, rcd, rp, ras] => format!("CL{cl}-{rcd}-{rp}-{ras}"),
            _ => String::new(),
        };
        let label = if p.name.starts_with("EXPO") {
            tr("EXPO 预设", "EXPO preset")
        } else {
            tr("XMP 预设", "XMP preset")
        };
        (
            Row::new(
                "profile",
                label,
                join(&[&format!("{} MT/s", p.speed_mts), &voltage]),
            ),
            Row::new("clock", tr("预设时序", "Preset timings"), timing),
        )
    } else {
        let kit = uniform(sticks, |m| {
            join(&[&clean(&m.manufacturer), &clean(&m.part_number)])
        })
        .unwrap_or_default();
        let max = uniform(sticks, |m| m.speed_mts)
            .flatten()
            .filter(|n| *n > 0)
            .map(|n| format!("{n} MT/s"))
            .unwrap_or_default();
        (
            Row::new("memory", tr("模组", "Module"), kit),
            Row::new("clock", tr("固件最大速率", "Firmware max"), max),
        )
    }
}

fn slot_map(modules: &[MemoryModule]) -> Vec<(String, bool)> {
    let mut slots = Vec::new();
    if modules.len() <= 6
        && modules
            .iter()
            .all(|m| m.size_bytes.is_some() && !m.slot.is_empty())
    {
        slots = modules
            .iter()
            .map(|m| (slot_label(&m.slot), m.size_bytes != Some(0)))
            .collect();
        if slots
            .iter()
            .any(|(s, _)| s.len() > 5 || s.is_empty() || !s.is_ascii())
        {
            slots.clear();
        }
    }
    slots
}

impl Card {
    pub fn from_ui(ui: &Flyout, snapshot: &Snapshot) -> Self {
        let options = ui.get_share_options();
        if snapshot.gpu.len() > 1
            && let Some(i) = adapter_index(snapshot, &options.gpu)
        {
            let next = &snapshot.gpu[(i + 1) % snapshot.gpu.len()];
            ui.set_share_adapter(
                format!(
                    "{} / {}   {}",
                    i + 1,
                    snapshot.gpu.len(),
                    clean(&snapshot.gpu[i].model)
                )
                .into(),
            );
            ui.set_share_next_adapter(next.id.as_str().into());
        } else {
            ui.set_share_adapter(Default::default());
            ui.set_share_next_adapter(Default::default());
        }
        Self::new(
            snapshot,
            &options,
            ui.get_system_language() == "zh",
            ui.get_share_dark(),
        )
    }

    fn new(s: &Snapshot, options: &ShareOptions, zh: bool, dark: bool) -> Self {
        let tr = |cn: &'static str, en: &'static str| if zh { cn } else { en };
        let memory = options.memory;
        let cpu = clean(&s.cpu.model)
            .replace("(R)", "")
            .replace("(TM)", "")
            .replace("(tm)", "");
        let board = clean(&s.motherboard.model);
        let modules = &s.memory.modules;
        // An unknown size is not an empty slot. Do not infer a kit from a partial table.
        let mut sticks: Vec<_> = modules.iter().filter(|m| m.size_bytes != Some(0)).collect();
        let mut installed = sticks
            .iter()
            .try_fold(0u64, |acc, m| acc.checked_add(m.size_bytes?))
            .filter(|n| *n > 0);
        // Missing rows can leave a plausible single DIMM even though the OS
        // has more usable RAM than all reported DIMMs combined.
        let incomplete = installed
            .zip(s.memory.total_bytes)
            .is_some_and(|(sum, usable)| sum < usable);
        if incomplete {
            sticks.clear();
            installed = None;
        }
        let total = installed
            .or(s.memory.total_bytes)
            .filter(|n| *n > 0)
            .map(memory_size)
            .unwrap_or_default();
        let kind = uniform(&sticks, |m| clean(&m.kind)).unwrap_or_default();
        let layout = uniform(&sticks, |m| m.size_bytes)
            .flatten()
            .map(|bytes| format!("{} × {}", sticks.len(), memory_size(bytes)))
            .unwrap_or_default();
        let speed = uniform(&sticks, |m| m.configured_mts)
            .flatten()
            .filter(|n| *n > 0);
        let manufacturer = match options.vendor.as_str() {
            name @ ("SK hynix" | "Samsung" | "Micron") => name.into(),
            _ => uniform(&sticks, |m| clean(&m.dram_manufacturer)).unwrap_or_default(),
        };
        let die = match options.die.as_str() {
            d @ ("A" | "M" | "B" | "C" | "D" | "E") => format!("{d}-die"),
            _ => String::new(),
        };
        let annotation = if !die.is_empty() || !options.vendor.is_empty() {
            tr("用户标注", "User note")
        } else {
            ""
        };
        let brand = if memory && zh && manufacturer == "SK hynix" {
            "海力士 SK hynix"
        } else {
            manufacturer.as_str()
        };
        let chips = Row::new("die", tr("颗粒", "DRAM ICs"), join(&[brand, &die]));
        let mut slots = Vec::new();

        let (title, stats, rows) = if memory {
            let rank = uniform(&sticks, |m| (m.ranks, m.device_width))
                .and_then(|(r, w)| {
                    Some(format!(
                        "{}R{}",
                        r?,
                        w.map(|n| format!("x{n}")).unwrap_or_default()
                    ))
                })
                .unwrap_or_default();
            let occupied = sticks
                .iter()
                .filter(|m| m.size_bytes.is_some())
                .map(|m| slot_label(&m.slot))
                .filter(|v| !v.is_empty())
                .collect::<Vec<_>>()
                .join(" + ");
            if !incomplete {
                slots = slot_map(modules);
            }
            let (profile, timings) = specifications(&sticks, zh);
            let platform = join(&[
                cpu.trim_start_matches("AMD ").trim_start_matches("Intel "),
                board
                    .trim_start_matches("ROG STRIX ")
                    .trim_end_matches(" GAMING WIFI"),
            ]);
            (
                tr("内存配置", "Memory specs"),
                [
                    Stat {
                        title: if kind.is_empty() { "RAM".into() } else { kind },
                        detail: if installed.is_none() && !total.is_empty() {
                            tr("系统可用总量", "OS usable").into()
                        } else {
                            join(&[&layout, &rank])
                        },
                        value: present(total),
                    },
                    Stat {
                        title: tr("配置速率", "Configured").into(),
                        detail: if speed.is_some() {
                            tr("固件报告", "Firmware").into()
                        } else {
                            String::new()
                        },
                        value: speed
                            .map(|n| format!("{n} MT/s"))
                            .unwrap_or_else(|| MISSING.into()),
                    },
                ],
                [
                    chips,
                    Row::new("slots", tr("插槽", "Slots"), occupied),
                    profile,
                    timings,
                    Row::new("board", tr("平台", "Platform"), platform),
                ],
            )
        } else {
            let gpu = adapter_index(s, &options.gpu).map(|i| &s.gpu[i]);
            let gpu_name = gpu.map(|g| clean(&g.model)).unwrap_or_default();
            let graphics = gpu_name.strip_prefix("NVIDIA ").unwrap_or(&gpu_name);
            let cpu_info = match (s.cpu.cores, s.cpu.threads) {
                (Some(c), Some(t)) if zh => format!("{c} 核 {t} 线程"),
                (Some(c), Some(t)) => format!("{c} cores / {t} threads"),
                _ => String::new(),
            };
            let vram = gpu
                .and_then(|g| g.vram_bytes)
                .filter(|n| *n > 0)
                .map(memory_size)
                .unwrap_or_default();
            let rate = match speed {
                Some(n) if !kind.is_empty() => format!("{kind}-{n}"),
                Some(n) => format!("{n} MT/s"),
                None => kind,
            };
            let ram = if installed.is_none() && !total.is_empty() {
                format!("{total} ({})", tr("系统可用", "OS usable"))
            } else {
                join(&[&total, &layout, &rate])
            };
            (
                tr("整机配置", "System specs"),
                [
                    Stat {
                        title: "CPU".into(),
                        detail: cpu_info,
                        value: present(cpu),
                    },
                    Stat {
                        title: "GPU".into(),
                        detail: vram,
                        value: present(graphics.into()),
                    },
                ],
                [
                    Row::new("board", tr("主板", "Board"), board),
                    Row::new("memory", tr("内存", "Memory"), ram),
                    chips,
                    Row::new("ssd", tr("存储", "Storage"), storage(s)),
                    Row::new("monitor", tr("系统", "OS"), clean(&s.device.os)),
                ],
            )
        };
        let bios = clean(&s.motherboard.bios);
        Self {
            title,
            dark,
            memory,
            stats,
            rows,
            annotation,
            slots,
            footer: if s.simulated {
                tr("模拟数据", "Simulated data")
            } else {
                tr("本机配置", "Local hardware")
            },
            bios: if options.hide_bios || bios.is_empty() {
                String::new()
            } else {
                format!("BIOS {bios}")
            },
        }
    }

    pub fn text(&self) -> String {
        let mut out = format!("Owls · {}\n", self.title);
        for stat in &self.stats {
            writeln!(
                out,
                "{}  {}",
                stat.title,
                join(&[&stat.value, &stat.detail])
            )
            .unwrap();
        }
        for row in &self.rows {
            write!(out, "{}  {}", row.key, row.value).unwrap();
            if row.icon == "die" && !self.annotation.is_empty() {
                write!(out, " ({})", self.annotation).unwrap();
            }
            out.push('\n');
        }
        out.push_str(&join(&[self.footer, &self.bios]));
        out
    }
}
