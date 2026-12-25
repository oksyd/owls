//! Optional DDR5 details from the kernel's spd5118 driver. Never enumerate
//! I²C addresses, load drivers or request elevated access.
use super::files;
use crate::core::{MemoryModule, MemoryProfile};
use std::{fs::File, os::unix::fs::FileExt, path::Path};

const DRIVER: &str = "sys/bus/i2c/drivers/spd5118";

pub(super) fn enrich(root: &Path, modules: &mut [MemoryModule]) {
    if !modules
        .iter()
        .any(|m| m.kind == "DDR5" && !m.part_number.is_empty())
    {
        return;
    }
    let mut records: Vec<_> = files(&root.join(DRIVER))
        .iter()
        .filter_map(|dir| {
            let (bus, address) = dir.file_name()?.to_str()?.split_once('-')?;
            bus.parse::<u32>().ok()?;
            if !("0050"..="0057").contains(&address) || address.len() != 4 {
                return None;
            }
            read_spd(&dir.join("eeprom"))
        })
        .collect();
    records.sort_by(|a, b| a.part_number.cmp(&b.part_number));

    // SMBIOS slot order has no defined relationship to I²C addresses. Never
    // assign a partially readable or internally inconsistent batch by index.
    for group in records.chunk_by(|a, b| a.part_number == b.part_number) {
        let spd = &group[0];
        let slots: Vec<_> = modules
            .iter_mut()
            .filter(|m| m.part_number == spd.part_number)
            .collect();
        if slots.len() != group.len()
            || group.iter().any(|m| m != spd)
            || slots.iter().any(|m| {
                m.kind != "DDR5"
                    || m.size_bytes != spd.size_bytes
                    || (m.ranks.is_some() && m.ranks != spd.ranks)
                    || (m.device_width.is_some() && m.device_width != spd.device_width)
                    || (!m.dram_manufacturer.is_empty()
                        && m.dram_manufacturer != spd.dram_manufacturer)
            })
        {
            continue;
        }
        for slot in slots {
            slot.ranks = spd.ranks;
            slot.device_width = spd.device_width;
            slot.dram_manufacturer.clone_from(&spd.dram_manufacturer);
            slot.profiles.clone_from(&spd.profiles);
        }
    }
}

fn read_spd(path: &Path) -> Option<MemoryModule> {
    let file = File::open(path).ok()?;
    let mut bytes = [0u8; 960];
    file.read_exact_at(&mut bytes[..512], 0).ok()?;
    // JEDEC DDR5, symmetric ranks, monolithic chips, two 32-bit subchannels.
    // Other organizations need different capacity calculations.
    if bytes[2] != 0x12
        || !valid_crc(&bytes[..512])
        || bytes[234] & 0x40 != 0
        || bytes[235] & 0xe7 != 0x22
    {
        return None;
    }
    let density_gbit = *[0u64, 4, 8, 12, 16, 24, 32, 48, 64].get(bytes[4] as usize)?;
    let width = *[4u8, 8, 16, 32].get((bytes[6] >> 5) as usize)?;
    let ranks = 1 + ((bytes[234] >> 3) & 7);
    let size = (density_gbit << 27) * u64::from(64 / width) * u64::from(ranks);
    if size == 0 {
        return None;
    }

    // Skip the manufacturing date and serial number (bytes 515..=520).
    file.read_exact_at(&mut bytes[521..554], 521).ok()?;
    let part = std::str::from_utf8(&bytes[521..551])
        .ok()?
        .trim_matches([' ', '\0']);
    if part.is_empty() || !part.is_ascii() || part.chars().any(char::is_control) {
        return None;
    }
    // JEP106 DRAM vendor, distinct from the DIMM vendor. The DRAM stepping
    // byte is vendor-specific and does not reliably identify the die.
    let dram = match bytes[552..554] {
        [0x80, 0xad] => "SK hynix",
        [0x80, 0xce] => "Samsung",
        [0x80, 0x2c] => "Micron",
        _ => "",
    };
    let mut module = MemoryModule {
        part_number: part.to_owned(),
        size_bytes: Some(size),
        device_width: Some(width),
        ranks: Some(ranks),
        dram_manufacturer: dram.into(),
        ..Default::default()
    };
    if file.read_exact_at(&mut bytes[640..], 640).is_ok() {
        module.profiles = profiles(&bytes);
    }
    Some(module)
}

fn word(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

// CRC-16/XMODEM. Base SPD, XMP headers/profiles and EXPO each have their
// own trailing little-endian checksum.
fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0u16;
    for byte in bytes {
        crc ^= u16::from(*byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 == 0 {
                crc << 1
            } else {
                (crc << 1) ^ 0x1021
            };
        }
    }
    crc
}

fn valid_crc(block: &[u8]) -> bool {
    let end = block.len() - 2;
    crc16(&block[..end]) == word(block, end)
}

// Intel XMP 3.0 and AMD EXPO share the space starting at 832. Ignore
// user profiles and custom strings, and never infer active timings here.
fn profiles(bytes: &[u8; 960]) -> Vec<MemoryProfile> {
    let mut result = Vec::new();
    let expo = &bytes[832..];
    let has_expo = expo.starts_with(b"EXPO");
    if has_expo && expo[4] >> 4 == 1 && valid_crc(expo) {
        for i in 0..2 {
            let p = &expo[10 + i * 40..];
            if expo[5] & (1 << i) != 0
                && let Some(profile) =
                    profile(format!("EXPO {}", i + 1), p[0], word(p, 4), &p[6..14])
            {
                result.push(profile);
            }
        }
    }
    let xmp = &bytes[640..704];
    if xmp.starts_with(&[0x0c, 0x4a, 0x30]) && valid_crc(xmp) {
        let end = if has_expo { 832 } else { 896 };
        for (i, p) in bytes[704..end].as_chunks::<64>().0.iter().enumerate() {
            if xmp[3] & (1 << i) != 0
                && valid_crc(p)
                && let Some(profile) =
                    profile(format!("XMP {}", i + 1), p[1], word(p, 5), &p[13..21])
            {
                result.push(profile);
            }
        }
    }
    result
}

fn profile(name: String, vdd: u8, period_ps: u16, times_ps: &[u8]) -> Option<MemoryProfile> {
    let period = u32::from(period_ps);
    if !(100..=1000).contains(&period) {
        return None;
    }
    // Only report a nominal 100 MT/s bin when its period agrees to 1 ps.
    let speed_mts = (20_000 + period / 2) / period * 100;
    if (speed_mts * period).abs_diff(2_000_000) > speed_mts {
        return None;
    }
    let mut timings = Vec::with_capacity(4);
    for offset in [0, 2, 4, 6] {
        let ps = word(times_ps, offset);
        if ps < period_ps || ps == u16::MAX {
            return None;
        }
        timings.push(((u32::from(ps) + period / 2) / period) as u16);
    }
    let mv = u16::from(vdd >> 5) * 1000 + u16::from(vdd & 31) * 50;
    Some(MemoryProfile {
        name,
        speed_mts,
        voltage_mv: (vdd & 31 < 20 && (900..=2000).contains(&mv)).then_some(mv),
        timings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn seal(block: &mut [u8]) {
        let end = block.len() - 2;
        let sum = crc16(&block[..end]);
        block[end..].copy_from_slice(&sum.to_le_bytes());
    }

    fn image() -> [u8; 960] {
        let mut bytes = [0u8; 960];
        bytes[2] = 0x12;
        bytes[4] = 4;
        bytes[6] = 0x20;
        bytes[235] = 0x22;
        seal(&mut bytes[..512]);
        bytes[521..527].copy_from_slice(b"TEST16");
        bytes[552..554].copy_from_slice(&[0x80, 0xad]);
        bytes[640..644].copy_from_slice(&[0x0c, 0x4a, 0x30, 1]);
        seal(&mut bytes[640..704]);
        bytes[705] = 0x27;
        bytes[709..711].copy_from_slice(&333u16.to_le_bytes());
        for (i, ps) in [10_000u16, 12_660, 12_660, 32_000].into_iter().enumerate() {
            bytes[717 + i * 2..719 + i * 2].copy_from_slice(&ps.to_le_bytes());
        }
        seal(&mut bytes[704..768]);
        bytes[832..838].copy_from_slice(b"EXPO\x10\x11");
        bytes[842] = 0x27;
        bytes[846..848].copy_from_slice(&333u16.to_le_bytes());
        bytes.copy_within(717..725, 848);
        seal(&mut bytes[832..]);
        bytes
    }

    fn install(root: &Path, name: &str, data: &[u8]) {
        let path = root.join(DRIVER).join(name);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("eeprom"), data).unwrap();
    }

    fn dimm() -> MemoryModule {
        MemoryModule {
            part_number: "TEST16".into(),
            size_bytes: Some(16 << 30),
            kind: "DDR5".into(),
            configured_mts: Some(4800),
            ..Default::default()
        }
    }

    #[test]
    fn profiles_are_presets_and_must_pass_their_own_checksums() {
        assert_eq!(crc16(b"123456789"), 0x31c3);
        let root = tempfile::tempdir().unwrap();
        let mut bytes = image();
        install(root.path(), "1-0050", &bytes);
        let mut slots = [dimm()];
        enrich(root.path(), &mut slots);
        let m = &slots[0];
        assert_eq!(m.dram_manufacturer, "SK hynix");
        assert_eq!((m.ranks, m.device_width), (Some(1), Some(8)));
        assert_eq!(m.configured_mts, Some(4800));
        assert_eq!(m.profiles.len(), 2);
        assert_eq!(m.profiles[0].name, "EXPO 1");
        assert_eq!(m.profiles[1].name, "XMP 1");
        for p in &m.profiles {
            assert_eq!(p.speed_mts, 6000);
            assert_eq!(p.timings, [30, 38, 38, 96]);
            assert_eq!(p.voltage_mv, Some(1350));
        }
        bytes[709] ^= 1;
        assert_eq!(profiles(&bytes), m.profiles[..1]);
        bytes[843] ^= 1;
        assert!(profiles(&bytes).is_empty());
        bytes[709] ^= 1;
        bytes[644] ^= 1;
        assert!(profiles(&bytes).is_empty());
    }

    #[test]
    fn duplicates_require_complete_and_consistent_data() {
        let root = tempfile::tempdir().unwrap();
        let mut bytes = image();
        let mut slots = [dimm(), dimm()];
        install(root.path(), "1-0051", &bytes);
        enrich(root.path(), &mut slots);
        assert_eq!(slots, [dimm(), dimm()]);
        bytes[553] = 0xce;
        install(root.path(), "1-0052", &bytes);
        enrich(root.path(), &mut slots);
        assert_eq!(slots, [dimm(), dimm()]);
        install(root.path(), "1-0051", &bytes);
        enrich(root.path(), &mut slots);
        assert!(slots.iter().all(|m| m.dram_manufacturer == "Samsung"));
    }

    #[test]
    fn invalid_crc_short_reads_and_capacity_mismatches_are_ignored() {
        let root = tempfile::tempdir().unwrap();
        let mut bytes = image();
        let mut slots = [dimm()];
        install(root.path(), "1-0050", &bytes[..550]);
        enrich(root.path(), &mut slots);
        assert_eq!(slots, [dimm()]);
        bytes[4] = 5;
        seal(&mut bytes[..512]);
        install(root.path(), "1-0050", &bytes);
        enrich(root.path(), &mut slots);
        assert_eq!(slots, [dimm()]);
        bytes[4] = 4;
        install(root.path(), "1-0050", &bytes);
        enrich(root.path(), &mut slots);
        assert_eq!(slots, [dimm()]);
    }
}
