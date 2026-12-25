//! Linux exports the raw SMBIOS table to privileged readers. With ordinary
//! permissions, systemd's dmi_memory_id may already have decoded the slots.
use crate::{core::MemoryModule, hal::smbios};
use std::{collections::BTreeMap, fs::File, io::Read, path::Path};

fn read(path: &Path) -> Option<Vec<u8>> {
    const LIMIT: u64 = 4 * 1024 * 1024;
    let mut bytes = Vec::new();
    let len = File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (len as u64 <= LIMIT).then_some(bytes)
}

pub(super) fn modules(root: &Path) -> Vec<MemoryModule> {
    if let Some(table) = read(&root.join("sys/firmware/dmi/tables/DMI")) {
        let modules = smbios::identify(&table).modules;
        if !modules.is_empty() {
            return modules;
        }
    }
    read(&root.join("run/udev/data/+dmi:id"))
        .map(|data| udev_modules(&data))
        .unwrap_or_default()
}

fn udev_modules(data: &[u8]) -> Vec<MemoryModule> {
    let mut slots: BTreeMap<usize, MemoryModule> = BTreeMap::new();
    for line in data.split(|&b| b == b'\n') {
        let Some(entry) = line.strip_prefix(b"E:MEMORY_DEVICE_") else {
            continue;
        };
        let Some((index, property)) = std::str::from_utf8(entry)
            .ok()
            .and_then(|s| s.split_once('_'))
        else {
            continue;
        };
        let Some(index) = index
            .parse::<usize>()
            .ok()
            .filter(|&i| i < smbios::MAX_MODULES)
        else {
            continue;
        };
        let Some((key, value)) = property.split_once('=') else {
            continue;
        };
        let text = || smbios::module_text(value).unwrap_or_default();
        // dmi_memory_id emits the 16-bit speed fields verbatim. Its 0xffff
        // sentinel is not a measured or configured transfer rate.
        let mts = || {
            value
                .parse::<u16>()
                .ok()
                .filter(|n| (1..u16::MAX).contains(n))
                .map(u32::from)
        };
        let dimm = slots.entry(index).or_default();
        match key {
            "LOCATOR" => {
                if let Some(locator) = smbios::module_text(value) {
                    dimm.slot = locator;
                }
            }
            "BANK_LOCATOR" if dimm.slot.is_empty() => dimm.slot = text(),
            "PRESENT" if value == "0" => dimm.size_bytes = Some(0),
            "SIZE" if dimm.size_bytes != Some(0) => {
                dimm.size_bytes = value.parse::<u64>().ok().filter(|&n| n > 0)
            }
            "TYPE" => dimm.kind = text(),
            "MANUFACTURER" => dimm.manufacturer = text(),
            "PART_NUMBER" => dimm.part_number = text(),
            "RANK" => dimm.ranks = value.parse::<u8>().ok().filter(|n| (1..=15).contains(n)),
            "SPEED_MTS" => dimm.speed_mts = mts(),
            "CONFIGURED_SPEED_MTS" => dimm.configured_mts = mts(),
            _ => {}
        }
    }
    slots
        .into_values()
        .filter(|dimm| dimm != &MemoryModule::default())
        .map(|dimm| {
            if dimm.size_bytes == Some(0) {
                MemoryModule {
                    slot: dimm.slot,
                    size_bytes: Some(0),
                    ..Default::default()
                }
            } else {
                dimm
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hal::linux::Linux;
    use std::fs;

    #[test]
    fn unprivileged_reader_uses_only_allowed_properties_in_slot_order() {
        let modules = udev_modules(
            b"\
E:MEMORY_DEVICE_10_LOCATOR=DIMM_B2\n\
E:MEMORY_DEVICE_10_PRESENT=0\n\
E:MEMORY_DEVICE_10_TYPE=DDR4\n\
E:MEMORY_DEVICE_2_LOCATOR=DIMM_A2\n\
E:MEMORY_DEVICE_2_SIZE=17179869184\n\
E:MEMORY_DEVICE_2_TYPE=DDR5\n\
E:MEMORY_DEVICE_2_MANUFACTURER=SK hynix\n\
E:MEMORY_DEVICE_2_PART_NUMBER= MD123    \n\
E:MEMORY_DEVICE_2_SERIAL_NUMBER=private\n\
E:MEMORY_DEVICE_2_ASSET_TAG=private\n\
E:MEMORY_DEVICE_2_RANK=2\n\
E:MEMORY_DEVICE_2_SPEED_MTS=6000\n\
E:MEMORY_DEVICE_2_CONFIGURED_SPEED_MTS=5600\n\
E:MEMORY_DEVICE_1_SERIAL_NUMBER=private\n\
E:MEMORY_DEVICE_999_LOCATOR=bad\n",
        );
        assert_eq!(modules.len(), 2);
        assert_eq!(modules[0].slot, "DIMM_A2");
        assert_eq!(modules[0].size_bytes, Some(16 << 30));
        assert_eq!(modules[0].kind, "DDR5");
        assert_eq!(modules[0].manufacturer, "SK hynix");
        assert_eq!(modules[0].part_number, "MD123");
        assert_eq!(modules[0].ranks, Some(2));
        assert_eq!(modules[0].speed_mts, Some(6000));
        assert_eq!(modules[0].configured_mts, Some(5600));
        assert_eq!(modules[1].slot, "DIMM_B2");
        assert_eq!(modules[1].size_bytes, Some(0));
        assert!(modules[1].kind.is_empty());
        assert!(!format!("{modules:?}").contains("private"));
    }

    #[test]
    fn raw_records_take_precedence_over_udev_and_malformed_tables_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("sys/firmware/dmi/tables")).unwrap();
        fs::create_dir_all(root.join("run/udev/data")).unwrap();
        fs::write(
            root.join("run/udev/data/+dmi:id"),
            "E:MEMORY_DEVICE_0_LOCATOR=Unknown\nE:MEMORY_DEVICE_0_BANK_LOCATOR=Bank A\n",
        )
        .unwrap();
        let path = root.join("sys/firmware/dmi/tables/DMI");
        let mut record = vec![0; 0x15];
        record[0] = 17;
        record[1] = 0x15;
        record[0x10] = 1;
        record.extend_from_slice(b"DIMM_A2\0\0");
        fs::write(&path, &record).unwrap();
        assert_eq!(modules(root)[0].slot, "DIMM_A2");
        fs::write(&path, &record[..0x15]).unwrap();
        assert_eq!(modules(root)[0].slot, "Bank A");
    }

    #[test]
    fn immutable_module_inventory_is_cached_only_for_this_kernel() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("run/udev/data")).unwrap();
        let path = root.join("run/udev/data/+dmi:id");
        fs::write(
            &path,
            "E:MEMORY_DEVICE_0_LOCATOR=DIMM_A1\nE:MEMORY_DEVICE_0_SPEED_MTS=65535\n",
        )
        .unwrap();
        let kernel = Linux::from_root(root);
        let dimms = kernel.identity().modules;
        assert_eq!(dimms[0].speed_mts, None);
        assert_eq!(dimms[0].size_bytes, None);
        fs::remove_file(path).unwrap();
        assert_eq!(kernel.identity().modules, dimms);
        assert!(Linux::from_root(root).identity().modules.is_empty());
    }
}
