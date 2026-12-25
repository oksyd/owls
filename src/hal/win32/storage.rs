//! Machine inventory collected off the polling thread. WMI exposes storage
//! sizes as decimal strings (CIM_UINT64), including for drives above 4 GiB.
use super::wmi::Session;
use crate::{core::StorageDevice, hal::storage::disk};
use windows::core::w;

#[derive(Default)]
pub(crate) struct Inventory {
    pub disks: Vec<StorageDevice>,
    pub os: Option<String>,
    pub version: Option<String>,
}

fn physical(bus: u32, model: &str, size: Option<String>) -> Option<StorageDevice> {
    // MSFT_PhysicalDisk BusType: SCSI, ATA, SAS, SATA, MMC and NVMe.
    // Omit virtual disks, remote storage, removable buses and RAID volumes.
    if !matches!(bus, 1 | 3 | 10 | 11 | 13 | 17) {
        return None;
    }
    disk(model, size.and_then(|s| s.trim().parse().ok()))
}

pub(crate) fn inventory() -> Inventory {
    let mut result = Inventory::default();
    if let Ok(session) = Session::cimv2()
        && let Ok(row) = session.one("SELECT Caption, Version FROM Win32_OperatingSystem")
    {
        let clean = |value: String| {
            let text = value.trim();
            (!text.is_empty() && text.len() <= 128 && !text.contains(char::is_control))
                .then(|| text.to_string())
        };
        result.os = row.text(w!("Caption")).ok().and_then(clean);
        result.version = row.text(w!("Version")).ok().and_then(clean);
    }
    if let Ok(session) = Session::storage()
        && let Ok(rows) = session.query("SELECT BusType, Model, Size FROM MSFT_PhysicalDisk")
    {
        result.disks = rows
            .into_iter()
            .filter_map(|row| {
                physical(
                    row.number(w!("BusType")).ok()?,
                    &row.text(w!("Model")).ok()?,
                    row.text(w!("Size")).ok(),
                )
            })
            .collect();
        result
            .disks
            .sort_by(|a, b| a.model.cmp(&b.model).then(a.size_bytes.cmp(&b.size_bytes)));
        result.disks.truncate(32);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_physical_disks_keep_their_full_capacity() {
        let drive = physical(17, "Test SSD", Some("2000398934016".into())).unwrap();
        assert_eq!(drive.size_bytes, Some(2_000_398_934_016));
        assert_eq!(physical(11, "Test HDD", None).unwrap().size_bytes, None);
        for bus in [0, 7, 8, 9, 14, 15, 16] {
            assert!(physical(bus, "Test SSD", None).is_none());
        }
    }
}
