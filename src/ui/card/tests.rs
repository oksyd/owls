use super::*;
use crate::core::{Gpu, Memory, StorageDevice};

fn system() -> Snapshot {
    let sticks = ["DIMM_A2", "DIMM_B2"].map(|slot| MemoryModule {
        slot: slot.into(),
        size_bytes: Some(16 * GIB),
        kind: "DDR5".into(),
        manufacturer: "Module brand".into(),
        part_number: "Model-ABC".into(),
        dram_manufacturer: "SK hynix".into(),
        configured_mts: Some(5600),
        speed_mts: Some(6400),
        ranks: Some(1),
        device_width: Some(8),
        profiles: vec![MemoryProfile {
            name: "EXPO 1".into(),
            speed_mts: 6000,
            voltage_mv: Some(1350),
            timings: vec![30, 38, 38, 96],
        }],
    });
    let mut s = Snapshot {
        memory: Memory {
            total_bytes: Some(31 * GIB),
            modules: sticks.into(),
            ..Default::default()
        },
        ..Default::default()
    };
    s.motherboard.bios = "2613".into();
    s.device.os = "Example OS".into();
    s.gpu = vec![
        Gpu {
            model: "iGPU".into(),
            ..Default::default()
        },
        Gpu {
            model: "Discrete".into(),
            vram_bytes: Some(12 * GIB),
            ..Default::default()
        },
    ];
    s.storage.push(StorageDevice {
        model: "Example".into(),
        size_bytes: Some(2_000_000_000_000),
    });
    s
}

#[test]
fn memory_card_separates_firmware_and_presets_and_user_notes() {
    let s = system();
    let mut options = ShareOptions {
        memory: true,
        ..Default::default()
    };
    let plain = Card::new(&s, &options, true, false);
    assert_eq!(plain.stats[0].value, "32 GB");
    assert_eq!(plain.stats[0].detail, "2 × 16 GB · 1Rx8");
    assert_eq!(plain.stats[1].value, "5600 MT/s");
    assert_eq!(plain.rows[0].value, "海力士 SK hynix");
    assert_eq!(plain.rows[1].value, "A2 + B2");
    assert_eq!(plain.rows[2].value, "6000 MT/s · 1.35 V");
    assert_eq!(plain.rows[3].value, "CL30-38-38-96");
    assert!(!plain.text().contains("-die"));
    options.die = "A".into();
    options.hide_bios = true;
    for memory in [true, false] {
        options.memory = memory;
        let card = Card::new(&s, &options, true, false);
        assert!(card.text().contains("SK hynix · A-die (用户标注)"));
        assert!(!card.text().contains("2613"));
        assert!(!card.text().contains("BIOS"));
        if !memory {
            assert!(card.text().contains("DDR5-5600"));
            assert!(card.text().contains("Discrete · 12 GB"));
            assert!(card.text().contains("Example · 2 TB"));
        }
    }
}

#[test]
fn board_visibility_is_independent_of_bios_and_memory_notes() {
    let mut s = system();
    s.cpu.model = "Example CPU".into();
    s.motherboard.model = "Private board".into();
    for memory in [false, true] {
        let mut options = ShareOptions {
            memory,
            die: "A".into(),
            ..Default::default()
        };
        let original = Card::new(&s, &options, false, false);
        assert!(original.text().contains("Private board"));
        assert_eq!(original.rows.len(), 5);
        options.hide_board = true;
        let card = Card::new(&s, &options, false, false);
        let text = card.text();
        assert!(!text.contains("Private board"));
        assert!(text.contains("Example CPU"));
        assert!(text.contains("BIOS 2613"));
        assert!(text.contains("A-die (User note)"));
        if memory {
            assert_eq!(card.rows.last().unwrap().value, "Example CPU");
        } else {
            assert_eq!(card.rows.len(), 4);
            assert!(!card.rows.iter().any(|row| row.icon == "board"));
        }
        // The complete input to the PNG renderer must be independent of the model.
        let mut other = s.clone();
        other.motherboard.model.clear();
        assert_eq!(card, Card::new(&other, &options, false, false));
    }
}

#[test]
fn essentials_omits_identifying_details_and_notes_from_both_exports() {
    let mut s = system();
    s.cpu.model = "My CPU".into();
    s.gpu[0].id = "first".into();
    s.motherboard.model = "Private board".into();
    let mut options = ShareOptions {
        essentials: true,
        gpu: "first".into(),
        vendor: "Samsung".into(),
        die: "A".into(),
        ..Default::default()
    };
    for presets in [true, false] {
        if !presets {
            for module in &mut s.memory.modules {
                module.profiles.clear();
            }
        }
        for memory in [false, true] {
            options.memory = memory;
            let card = Card::new(&s, &options, false, false);
            let text = card.text();
            assert!(text.contains("32 GB") && text.contains("5600"));
            if memory {
                assert!(!text.contains("My CPU") && !text.contains("iGPU"));
                assert_eq!(text.contains("CL30-38-38-96"), presets);
                assert_eq!(text.contains("Firmware max"), !presets);
            } else {
                assert!(text.contains("My CPU") && text.contains("iGPU"));
            }
            // Compare the complete renderer input with a machine on which
            // the omitted fields and manual notes were never present.
            let mut reduced = s.clone();
            reduced.motherboard = Default::default();
            reduced.device.os.clear();
            reduced.storage.clear();
            if memory {
                reduced.cpu = Default::default();
                reduced.gpu.clear();
            }
            for module in &mut reduced.memory.modules {
                module.slot.clear();
                module.manufacturer.clear();
                module.dram_manufacturer.clear();
                module.part_number.clear();
            }
            let automatic = ShareOptions {
                vendor: Default::default(),
                die: Default::default(),
                ..options.clone()
            };
            assert_eq!(card, Card::new(&reduced, &automatic, false, false));
        }
    }
}

#[test]
fn annotations_stay_on_the_inventory_captured_for_this_edit() {
    let mut snapshot = system();
    let specs = Specs::capture(&snapshot);
    let mut options = ShareOptions {
        hide_bios: true,
        die: "A".into(),
        ..Default::default()
    };

    snapshot.gpu.clear();
    snapshot.memory.modules.clear();
    // Toggling the theme and switching layouts must not adopt a later poll.
    let system = Card::compose(&specs, &options, false, true).text();
    assert!(system.contains("Discrete · 12 GB"));
    assert!(!system.contains("BIOS"));
    options.memory = true;
    let memory = Card::compose(&specs, &options, false, false).text();
    assert!(memory.contains("SK hynix · A-die (User note)"));
    assert!(memory.contains("2 × 16 GB"));
    let next = Card::new(&snapshot, &Default::default(), false, false).text();
    assert!(!next.contains("Discrete") && !next.contains("A-die"));
}

#[test]
fn missing_or_mixed_data_never_promotes_a_component_to_a_kit() {
    let mut s = system();
    let options = ShareOptions {
        memory: true,
        ..Default::default()
    };
    let b = &mut s.memory.modules[1];
    b.dram_manufacturer.clear();
    b.configured_mts = None;
    b.size_bytes = Some(8 * GIB);
    b.profiles.clear();
    s.memory.total_bytes = Some(23 * GIB);
    let mixed = Card::new(&s, &options, false, true);
    assert_eq!(mixed.stats[0].value, "24 GB");
    assert!(!mixed.stats[0].detail.contains('×'));
    assert!(mixed.stats[0].detail.contains("8 GB + 16 GB"));
    assert!(!mixed.text().contains("DRAM ICs"));
    assert!(!mixed.text().contains("Configured"));
    assert!(mixed.text().contains("Firmware max  6400 MT/s"));
    assert!(!mixed.text().contains("EXPO"));
    s.memory.modules[1].size_bytes = None;
    s.memory.total_bytes = Some(31 * GIB);
    let unknown = Card::new(&s, &options, false, true);
    assert!(unknown.slots.is_empty());
    assert!(unknown.text().contains("31 GB · OS usable"));
    s.memory.modules[1].size_bytes = Some(0);
    let partial = Card::new(&s, &options, false, true);
    assert!(partial.text().contains("31 GB · OS usable"));
    assert!(!partial.text().contains("1 × 16 GB"));
    assert!(partial.slots.is_empty());
    s.memory.total_bytes = Some(15 * GIB);
    let single = Card::new(&s, &options, false, true);
    assert_eq!(
        single.slots,
        [("A2".to_owned(), true), ("B2".to_owned(), false)]
    );
    assert_eq!(single.stats[0].value, "16 GB");
    let blank = Card::new(&Snapshot::default(), &options, false, true);
    assert!(blank.text().is_empty());
}

#[test]
fn mixed_layouts_preserve_known_sizes_and_chip_makers_without_guessing() {
    let mut s = system();
    s.memory.total_bytes = Some(23 * GIB);
    s.memory.modules[1].size_bytes = Some(8 * GIB);
    s.memory.modules[1].dram_manufacturer = "Micron".into();
    for memory in [true, false] {
        let options = ShareOptions {
            memory,
            ..Default::default()
        };
        let card = Card::new(&s, &options, false, false);
        assert!(card.text().contains("8 GB + 16 GB"));
        assert!(card.text().contains("Micron + SK hynix"));
        assert!(!card.text().contains("User note"));
        assert!(!card.text().contains('—'));
        let mut partial = s.clone();
        partial.memory.modules[1].size_bytes = None;
        partial.memory.modules[1].dram_manufacturer.clear();
        let card = Card::new(&partial, &options, false, false);
        assert!(!card.text().contains("16 GB"));
        assert!(!card.text().contains("SK hynix"));
    }
}

#[test]
fn volatile_telemetry_and_private_fields_never_reach_the_card() {
    let mut s = system();
    let mut options = ShareOptions {
        hide_bios: true,
        ..Default::default()
    };
    let mut private = s.clone();
    private.gpu[0].id = "private".into();
    private.gpu[1].driver = "/home/private".into();
    private.motherboard.bios = "private".into();
    private.device.model = "private".into();
    private.device.kernel = "private".into();
    private.history.push("private".into());
    private.alerts.push("private".into());
    private.timestamp = 77;
    private.cpu.temperature_celsius = Some(80.);
    private.memory.available_bytes = Some(5 * GIB);
    for memory in [false, true] {
        options.memory = memory;
        let card = Card::new(&private, &options, false, true);
        assert_eq!(card, Card::new(&s, &options, false, true));
        assert!(!card.text().contains("private"));
    }
    s.simulated = true;
    assert!(
        Card::new(&s, &options, false, true)
            .text()
            .contains("Simulated data")
    );
}

#[test]
fn legacy_snapshots_still_decode_without_inventory() {
    let s: Snapshot =
        serde_json::from_str(r#"{"gpu":[{"id":"1"}],"memory":{"total_bytes":1024}}"#).unwrap();
    assert!(s.memory.modules.is_empty());
    assert_eq!(s.gpu[0].vram_bytes, None);
    assert!(s.storage.is_empty());
}

#[test]
fn malformed_model_fields_do_not_expose_paths_or_identifiers() {
    for input in [
        "Firmware /home/test",
        r"C:\Users\test\file",
        "192.0.2.5",
        "MAC 02:00:00:00:00:01",
        "{10000000-0000-0000-0000-000000000000}",
    ] {
        assert_eq!(clean(input), "");
    }
    for input in ["Debian GNU/Linux 13", "AMD Radeon RX 7600", "Model 1.0.3"] {
        assert_eq!(clean(input), input);
    }
}

#[test]
fn selected_graphics_survives_reordering_and_hides_identifiers() {
    let mut state = system();
    state.gpu[0].id = "secret-primary".into();
    state.gpu[1].id = "secret-discrete".into();
    let opts = ShareOptions {
        gpu: "secret-primary".into(),
        ..Default::default()
    };
    let card = Card::new(&state, &opts, false, false);
    assert_eq!(card.stats[1].value, "iGPU");
    assert!(!card.text().contains("secret"));
    state.gpu.reverse();
    assert_eq!(card, Card::new(&state, &opts, false, false));
    state.gpu.pop();
    assert_eq!(
        Card::new(&state, &opts, false, false).stats[1].value,
        "Discrete"
    );
}
