//! Shared simulated hardware for the in-memory provider and the snapshot example.
use crate::core::{MemoryModule, MemoryProfile, StorageDevice};

pub fn modules(laptop: bool) -> Vec<MemoryModule> {
    ["A1", "A2", "B1", "B2"]
        .into_iter()
        .filter(|slot| !laptop || slot.ends_with('2'))
        .map(|slot| {
            if slot.ends_with('1') {
                return MemoryModule {
                    slot: slot.into(),
                    size_bytes: Some(0),
                    ..Default::default()
                };
            }
            MemoryModule {
                slot: slot.into(),
                size_bytes: Some(16 << 30),
                kind: "DDR5".into(),
                manufacturer: "Owls".into(),
                part_number: "SIM-16G".into(),
                ranks: Some(1),
                speed_mts: Some(6000),
                configured_mts: Some(if laptop { 5600 } else { 6000 }),
                dram_manufacturer: "SK hynix".into(),
                device_width: Some(8),
                profiles: if laptop {
                    vec![]
                } else {
                    vec![MemoryProfile {
                        name: "EXPO 1".into(),
                        speed_mts: 6000,
                        voltage_mv: Some(1350),
                        timings: vec![30, 38, 38, 96],
                    }]
                },
            }
        })
        .collect()
}

pub fn storage() -> Vec<StorageDevice> {
    vec![StorageDevice {
        model: "Samsung 990 PRO".into(),
        size_bytes: Some(2_000_000_000_000),
    }]
}
