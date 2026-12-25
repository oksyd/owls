//! Only the model and size may leave the platform inventory. Never substitute
//! a device path, serial number, volume label or user-editable friendly name.
use crate::core::StorageDevice;

pub(super) fn disk(model: &str, size_bytes: Option<u64>) -> Option<StorageDevice> {
    let model = model.trim();
    if model.is_empty()
        || model.len() > 128
        || model.contains(['/', '\\'])
        || model.contains(char::is_control)
    {
        return None;
    }
    let lower = model.to_ascii_lowercase();
    if matches!(lower.as_str(), "unknown" | "none" | "n/a")
        || ["virtual", "vmware", "vbox", "qemu", "virtio"]
            .iter()
            .any(|name| lower.contains(name))
    {
        return None;
    }
    Some(StorageDevice {
        model: model.into(),
        size_bytes: size_bytes.filter(|n| *n != 0 && *n != u64::MAX),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_must_not_be_a_path_or_virtual_disk() {
        for bad in [
            "",
            "QEMU HARDDISK",
            "Virtual HD",
            r"\\.\PhysicalDrive0",
            "/dev/sda",
            "disk\nlabel",
        ] {
            assert!(disk(bad, Some(42)).is_none());
        }
        let drive = disk("  Example SSD  ", Some(u64::MAX)).unwrap();
        assert_eq!(drive.model, "Example SSD");
        assert_eq!(drive.size_bytes, None);
    }
}
