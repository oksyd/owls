use crate::{core::MemoryModule, hal::Identity};
use std::collections::BTreeSet;

pub(super) const MAX_MODULES: usize = 256;

fn word(data: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        data.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn extended(data: &[u8], offset: usize) -> Option<u32> {
    let value = u32::from_le_bytes(data.get(offset..offset + 4)?.try_into().ok()?);
    // The high bit is reserved in both the extended size and speed fields.
    (value <= 0x7fff_ffff).then_some(value)
}

fn capacity(data: &[u8]) -> Option<u64> {
    match word(data, 0x0c)? {
        0xffff | 0x8000 => None,
        0x7fff => extended(data, 0x1c)
            .filter(|&mib| mib > 0)
            .map(|mib| u64::from(mib) << 20),
        size if size & 0x8000 != 0 => Some(u64::from(size & 0x7fff) << 10),
        size => Some(u64::from(size) << 20),
    }
}

fn speed(data: &[u8], offset: usize, extra: usize) -> Option<u32> {
    match word(data, offset)? {
        0 => None,
        0xffff => extended(data, extra).filter(|&mts| mts >= 0xffff),
        mts => Some(u32::from(mts)),
    }
}

fn memory_type(code: u8) -> &'static str {
    match code {
        0x0f => "SDRAM",
        0x12 => "DDR",
        0x13 => "DDR2",
        0x14 => "DDR2 FB-DIMM",
        0x18 => "DDR3",
        0x1a => "DDR4",
        0x1b => "LPDDR",
        0x1c => "LPDDR2",
        0x1d => "LPDDR3",
        0x1e => "LPDDR4",
        0x20 => "HBM",
        0x21 => "HBM2",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        0x24 => "HBM3",
        _ => "",
    }
}

pub(super) fn module_text(value: &str) -> Option<String> {
    let value = value.trim();
    if value.len() > 128
        || value.contains(char::is_control)
        || matches!(
            value.to_ascii_lowercase().as_str(),
            "" | "unknown"
                | "none"
                | "not specified"
                | "other"
                | "default string"
                | "to be filled by o.e.m."
                | "not installed"
                | "no module installed"
        )
    {
        return None;
    }
    Some(value.to_owned())
}

// SMBIOS Type 17. The serial number (0x18) and asset tag (0x19) are
// deliberately excluded. The two speed fields have distinct meanings.
fn module(fields: &[u8], text: impl Fn(usize) -> Option<String>) -> MemoryModule {
    let label = |offset| text(offset).and_then(|s| module_text(&s));
    let mut dimm = MemoryModule {
        slot: label(0x10).or_else(|| label(0x11)).unwrap_or_default(),
        size_bytes: capacity(fields),
        ..Default::default()
    };
    if dimm.size_bytes != Some(0) {
        dimm.kind = memory_type(fields[0x12]).into();
        dimm.manufacturer = label(0x17).unwrap_or_default();
        dimm.part_number = label(0x1a).unwrap_or_default();
        dimm.ranks = fields.get(0x1b).map(|b| b & 0xf).filter(|&n| n > 0);
        dimm.speed_mts = speed(fields, 0x15, 0x54);
        dimm.configured_mts = speed(fields, 0x20, 0x58);
    }
    dimm
}

fn physical_cores(fields: &[u8]) -> Option<usize> {
    let count = match *fields.get(0x23)? {
        0xff if fields.len() >= 0x2c => word(fields, 0x2a)?,
        n => u16::from(n),
    };
    (1..u16::MAX).contains(&count).then_some(usize::from(count))
}

/// Parse only the non-identifying fields from a raw SMBIOS table. In
/// particular, never return system UUIDs, serial numbers or asset tags.
pub(super) fn identify(mut table: &[u8]) -> Identity {
    let mut identity = Identity::default();
    let mut cores = Some(0usize);
    let mut other_arrays = BTreeSet::new();
    let mut modules = Vec::new();
    while let [kind, length, ..] = table {
        let length = *length as usize;
        if *kind == 127 || length < 4 || length > table.len() {
            break;
        }
        let (fields, strings) = table.split_at(length);
        let Some(end) = strings.windows(2).position(|pair| pair == [0, 0]) else {
            break;
        };
        let text = |offset: usize| -> Option<String> {
            let index = fields.get(offset)?.checked_sub(1)?;
            let value = strings[..end].split(|&b| b == 0).nth(index as usize)?;
            let value = std::str::from_utf8(value).ok()?.trim();
            (!value.is_empty() && !value.contains(char::is_control)).then(|| value.to_owned())
        };
        match kind {
            0 => identity.bios = text(5),
            1 => {
                identity.vendor = text(4);
                identity.model = text(5);
                identity.thinkpad_version(text(6));
            }
            2 if identity.board_model.is_none() => {
                identity.board_vendor = text(4);
                identity.board_model = text(5);
                identity.board_revision = text(6);
            }
            3 if identity.chassis.is_none() => identity.chassis = fields.get(5).map(|c| c & 0x7f),
            4 => {
                if identity.cpu.is_none() {
                    identity.cpu = text(16);
                }
                // Count every populated processor socket, or report unknown
                // if a populated processor omits its core count.
                if fields.get(0x18).is_some_and(|status| status & 0x40 != 0) {
                    cores = cores.and_then(|n| n.checked_add(physical_cores(fields)?));
                }
            }
            // Exclude arrays explicitly designated as video, flash,
            // non-volatile or cache memory. Some systems omit Type 16.
            16 if matches!(fields.get(5), Some(4..=7)) => {
                other_arrays.insert(u16::from_le_bytes([fields[2], fields[3]]));
            }
            17 if length >= 0x15 && modules.len() < MAX_MODULES => {
                let handle = u16::from_le_bytes([fields[4], fields[5]]);
                modules.push((handle, module(fields, text)));
            }
            _ => {}
        }
        table = &strings[end + 2..];
    }
    identity.cores = cores.filter(|&n| n > 0);
    identity.modules = modules
        .into_iter()
        .filter(|(handle, _)| !other_arrays.contains(handle))
        .map(|(_, dimm)| dimm)
        .collect();
    identity
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(size: u16) -> Vec<u8> {
        let mut record = vec![0u8; 0x5c];
        record[..2].copy_from_slice(&[17, 0x5c]);
        record[0x0c..0x0e].copy_from_slice(&size.to_le_bytes());
        record[0x10] = 1;
        record[0x12] = 0x22;
        record[0x15..0x17].copy_from_slice(&6000u16.to_le_bytes());
        record[0x17..0x1c].copy_from_slice(&[2, 3, 4, 5, 0x82]);
        record[0x20..0x22].copy_from_slice(&5600u16.to_le_bytes());
        record.extend_from_slice(b"DIMM_A2\0SK hynix\0private serial\0private asset\0MD123   \0\0");
        record
    }

    #[test]
    fn memory_keeps_distinct_rates_and_omits_unrelated_arrays_and_private_fields() {
        let mut raw = device(16384);
        let mut video = device(8192);
        video[4] = 42;
        raw.extend(video);
        raw.extend_from_slice(&[16, 6, 42, 0, 0, 4, 0, 0]);
        let modules = identify(&raw).modules;
        assert_eq!(modules.len(), 1);
        let module = &modules[0];
        assert_eq!(module.slot, "DIMM_A2");
        assert_eq!(module.size_bytes, Some(16 << 30));
        assert_eq!(module.kind, "DDR5");
        assert_eq!(module.manufacturer, "SK hynix");
        assert_eq!(module.part_number, "MD123");
        assert_eq!(module.ranks, Some(2));
        assert_eq!(module.speed_mts, Some(6000));
        assert_eq!(module.configured_mts, Some(5600));
        assert!(!format!("{module:?}").contains("private"));
        for end in 0..raw.len() {
            identify(&raw[..end]);
        }
    }

    #[test]
    fn memory_decodes_extensions_and_preserves_unknown_and_empty_slots() {
        let mut raw = device(0x7fff);
        raw[0x1c..0x20].copy_from_slice(&65536u32.to_le_bytes());
        raw[0x15..0x17].fill(0xff);
        raw[0x20..0x22].fill(0xff);
        raw[0x54..0x58].copy_from_slice(&90000u32.to_le_bytes());
        raw[0x58..0x5c].copy_from_slice(&80000u32.to_le_bytes());
        raw.extend(device(0));
        raw.extend(device(0xffff));
        raw.extend(device(0x8002));
        let modules = identify(&raw).modules;
        assert_eq!(modules[0].size_bytes, Some(64 << 30));
        assert_eq!(modules[0].speed_mts, Some(90000));
        assert_eq!(modules[0].configured_mts, Some(80000));
        assert_eq!(modules[1].slot, "DIMM_A2");
        assert_eq!(modules[1].size_bytes, Some(0));
        assert_eq!(modules[1].speed_mts, None);
        assert_eq!(modules[2].size_bytes, None);
        assert_eq!(modules[3].size_bytes, Some(2048));
        let mut old = raw[..0x17].to_vec();
        old[1] = 0x17;
        old.extend_from_slice(b"A1\0\0");
        let m = &identify(&old).modules[0];
        assert_eq!(m.size_bytes, None);
        assert_eq!(m.speed_mts, None);
        assert_eq!(m.configured_mts, None);
        assert_eq!(m.ranks, None);
    }

    #[test]
    fn core_counts_require_complete_data_for_populated_sockets() {
        let mut processor = vec![0; 0x2c + 2];
        processor[0] = 4;
        processor[1] = 0x2c;
        processor[0x23] = 8;
        let mut raw = processor.clone(); // empty socket
        processor[0x18] = 0x41;
        raw.extend_from_slice(&processor);
        processor[0x23] = 0xff;
        processor[0x2a..0x2c].copy_from_slice(&256u16.to_le_bytes());
        raw.extend_from_slice(&processor);
        assert_eq!(identify(&raw).cores, Some(264));
        processor[0x23] = 0;
        raw.extend_from_slice(&processor);
        assert_eq!(identify(&raw).cores, None);
    }

    #[test]
    fn thinkpad_family_and_machine_type_are_distinct_from_the_serial() {
        let raw = b"\x01\x08\x00\x00\x01\x02\x03\x04LENOVO\x0021AA\x00ThinkPad T14 Gen 3\x00private\x00\x00";
        assert_eq!(
            identify(raw).model.as_deref(),
            Some("ThinkPad T14 Gen 3 (21AA)")
        );
    }

    #[test]
    fn rejects_malformed_records_and_skips_private_strings() {
        let table = b"\x01\x08\x00\x00\x01\x02\x00\x03vendor\0model\0serial\0\0\x03\x06\x00\x00\x00\x8a\0\0";
        let result = identify(table);
        assert_eq!(result.model.as_deref(), Some("model"));
        assert_eq!(result.chassis, Some(10));
        assert!(!format!("{result:?}").contains("serial"));
        for end in 0..table.len() {
            identify(&table[..end]);
        }
        assert!(identify(b"\x01\x03\x00\x00\x01name\0\0").vendor.is_none());
    }
}
