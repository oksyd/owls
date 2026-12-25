//! Cached block-layer attributes only. No block device opens or SMART commands.
use super::{Linux, basename, files, read};
use crate::{core::StorageDevice, hal::storage::disk};
use std::path::Path;

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn model(path: &Path) -> Option<String> {
    let name = basename(path)?;
    let device = path.join("device");
    if let Some((controller, namespace)) = name.strip_prefix("nvme").and_then(|n| n.split_once('n'))
    {
        if !digits(controller)
            || !digits(namespace)
            || read(device.join("transport")).is_some_and(|t| t != "pcie")
        {
            return None;
        }
        read(device.join("model"))
    } else if name
        .strip_prefix("sd")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_lowercase()))
        && read(device.join("type"))?.as_str() == "0"
    {
        // SCSI direct-access disk, including SATA devices using libata.
        read(device.join("model"))
    } else if name.strip_prefix("mmcblk").is_some_and(digits) && read(device.join("type"))? == "MMC"
    {
        read(device.join("name"))
    } else {
        None
    }
}

impl Linux {
    pub(crate) fn storage(&self) -> Vec<StorageDevice> {
        files(&self.root.join("sys/block"))
            .into_iter()
            .filter_map(|path| {
                let model = model(&path)?;
                if read(path.join("removable"))? != "0" {
                    return None;
                }
                // sysfs size uses 512-byte sectors, even on 4Kn drives.
                let bytes = read(path.join("size"))
                    .and_then(|s| s.parse::<u64>().ok())
                    .and_then(|blocks| blocks.checked_mul(512));
                disk(&model, bytes)
            })
            .take(32)
            .collect()
    }
}
