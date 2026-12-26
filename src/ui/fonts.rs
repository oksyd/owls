//! Local fallback for Windows images without Chinese language fonts.
use slint::fontique_012::fontique;
use std::sync::Arc;

// Share the same bytes between Slint and the independent PNG renderer.
pub(super) static UI_SC: &[u8] = include_bytes!("assets/fonts/owls-ui-sc.otf");

// The language picker needs Han glyphs even when the UI is in English.
// Register once per Slint collection and keep Latin and numeral fonts intact.
pub(super) fn install_han_fallbacks(fonts: &mut fontique::Collection) {
    if fonts.family_id("Owls UI SC").is_some() {
        return;
    }
    let embedded = fonts.register_fonts(fontique::Blob::new(Arc::new(UI_SC)), None);
    let han = fontique::Script::from_bytes(*b"Hani");
    let mut families = Vec::new();
    if cfg!(windows) {
        // DirectWrite can pick a regional fallback with incomplete coverage.
        for name in [
            "Microsoft YaHei UI",
            "Microsoft YaHei",
            "Noto Sans CJK SC",
            "Noto Sans SC",
            "Source Han Sans SC",
            "SimSun",
        ] {
            if let Some(id) = fonts.family_id(name) {
                families.push(id);
            }
        }
    }
    for id in fonts.fallback_families(han) {
        if !families.contains(&id) {
            families.push(id);
        }
    }
    families.extend(embedded.iter().map(|(id, _)| *id));
    fonts.set_fallbacks(han, families.into_iter());
}

#[test]
fn bundled_font_covers_localized_text_without_system_fonts() -> std::io::Result<()> {
    use std::{fs, path::Path};

    let mut fonts = fontique::Collection::new(fontique::CollectionOptions {
        shared: true,
        system_fonts: false,
    });
    install_han_fallbacks(&mut fonts);
    let han = fontique::Script::from_bytes(*b"Hani");
    let id = fonts.fallback_families(han).next().unwrap();
    let family = fonts.family(id).unwrap();
    assert_eq!(family.name(), "Owls UI SC");
    let cmap = family.fonts()[0].charmap_index().charmap(UI_SC).unwrap();

    // Some labels live in the language picker, share cards and Rust messages
    // outside the translation catalog. Check new files as well.
    let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                dirs.push(path);
            } else if matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("rs" | "slint" | "po" | "svg")
            ) {
                for ch in fs::read_to_string(&path)?.chars().filter(|c| !c.is_ascii()) {
                    assert!(
                        cmap.map(ch).is_some_and(|glyph| glyph != 0),
                        "Missing {ch:?} in Owls UI SC for {}",
                        path.display()
                    );
                }
            }
        }
    }
    Ok(())
}
