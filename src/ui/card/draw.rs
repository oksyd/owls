//! A single local vector template, rasterized once for preview, clipboard and PNG.
use super::{super::fonts::UI_SC, Card};
use resvg::usvg;
use std::{
    fmt::Write,
    sync::{Arc, OnceLock},
};
use tiny_skia::{Pixmap, Transform};

const TEMPLATE: &str = include_str!("../assets/share/card.svg");
const SIDE: u32 = 1200;

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            // The subset only fills missing glyphs. Latin text still needs a base font.
            if db.is_empty() {
                return Arc::new(db);
            }
            db.load_font_source(usvg::fontdb::Source::Binary(Arc::new(UI_SC)));
            for family in ["Segoe UI", "Ubuntu", "Noto Sans", "DejaVu Sans", "Arial"] {
                if db
                    .faces()
                    .any(|f| f.families.iter().any(|(name, _)| name == family))
                {
                    db.set_sans_serif_family(family);
                    break;
                }
            }
            Arc::new(db)
        })
        .clone()
}

#[derive(Default)]
struct Drawing {
    body: String,
    fields: Vec<(f32, String)>,
}

impl Drawing {
    // Measure with the actual system font. Keep long model names away from
    // the illustration and row labels. The text export retains the full name.
    fn field(&mut self, class: &str, x: i32, y: i32, width: f32, value: &str) {
        let id = self.fields.len();
        write!(
            self.body,
            r#"<text class="{class}" x="{x}" y="{y}" id="f{id}">{}</text>"#,
            escape(value)
        )
        .unwrap();
        self.fields.push((width, value.to_owned()));
    }

    fn tree(self, memory_type: &str) -> Result<usvg::Tree, String> {
        let opts = usvg::Options {
            fontdb: fonts(),
            ..Default::default()
        };
        if opts.fontdb.is_empty() {
            return Err("No system fonts available".into());
        }
        let stamp = match memory_type {
            "DDR3" | "DDR4" | "DDR5" => memory_type,
            _ => "RAM",
        };
        let mut svg = TEMPLATE
            .replace("<!--memory-type-->", stamp)
            .replace("<!--card-->", &self.body);
        let parse = |data: &str| usvg::Tree::from_str(data, &opts).map_err(|e| e.to_string());
        let tree = parse(&svg)?;
        let mut changed = false;
        for (i, (limit, value)) in self.fields.iter().enumerate() {
            let Some(node) = tree.node_by_id(&format!("f{i}")) else {
                continue;
            };
            let width = node.bounding_box().width();
            if width <= *limit {
                continue;
            }
            let mut label = value.clone();
            if width > limit * 1.35 {
                let count = (value.chars().count() as f32 * limit * 1.18 / width) as usize;
                label = value.chars().take(count).collect();
                label.push('…');
            }
            svg = svg.replacen(
                &format!(r#"id="f{i}">{}</text>"#, escape(value)),
                &format!(
                    r#"id="f{i}" textLength="{limit}" lengthAdjust="spacingAndGlyphs">{}</text>"#,
                    escape(&label)
                ),
                1,
            );
            changed = true;
        }
        if changed { parse(&svg) } else { Ok(tree) }
    }
}

impl Card {
    fn drawing(&self) -> Drawing {
        let mut d = Drawing::default();
        let (mode, base, hero, badge, ink, active, muted) = if self.dark {
            (
                "dark", "#272729", "graphite", "#323e4d", "#bdd7f8", "#ebebee", "#414144",
            )
        } else {
            (
                "light",
                "#fafafb",
                "porcelain",
                "#e5ecf6",
                "#305e92",
                "#363638",
                "#ebebee",
            )
        };
        let (art, transform) = if self.memory {
            ("ram-kit", "translate(308 91) scale(1.06)")
        } else {
            ("pc", "translate(389 88) scale(1.02)")
        };
        // Give sparse cards a larger hero instead of stretching one or two
        // available detail rows across the entire lower half.
        let details = (self.rows.len() * 88).min(265);
        let bottom = 543 - details;
        let height = bottom - 80;
        let shift = (height - 198) / 2;
        let stats = self.visible_stats().count();
        let art_shift = if stats > 0 {
            0
        } else if self.memory {
            -152
        } else {
            -180
        };
        write!(d.body,r##"<g class="{mode}">
            <rect width="600" height="600" fill="{base}"/>
            <rect y="80" width="600" height="{height}" fill="url(#hero-{hero})"/>
            <use xlink:href="#owl" class="brand" transform="translate(29 21)"/>
            <text class="logotype" x="74" y="49">Owls</text>
            <text class="title end" x="568" y="49">{}</text>
            <path class="rule" d="M32 79.5H568M32 {bottom}.5H568M32 543.5H568"/>
            <g transform="translate({art_shift} {shift})">
                <rect x="305" y="87" width="285" height="186" fill="url(#graph)" mask="url(#fade)" opacity=".28"/>
                <use xlink:href="#{art}" transform="{transform}"/>
            </g>"##, self.title).unwrap();
        for (i, stat) in self.visible_stats() {
            let offset = if stats == 1 { 43 } else { 86 * i as i32 };
            let y = if self.memory { 118 } else { 122 } + offset + shift as i32;
            let meta = if !self.memory {
                90
            } else if i == 1 {
                if stat.title.is_ascii() { 150 } else { 120 }
            } else if stat.title.len() > 5 {
                132
            } else {
                100
            };
            d.field("caption brand", 32, y, (meta - 40) as f32, &stat.title);
            if stat.value.is_empty() {
                d.field("hero", 32, y + 38, 352., &stat.detail);
                continue;
            }
            d.field(
                "meta muted",
                meta,
                y,
                if self.memory { 310. } else { 380. } - meta as f32,
                &stat.detail,
            );
            if self.memory {
                let (num, unit) = stat.value.split_once(' ').unwrap_or((&stat.value, ""));
                write!(d.body,r#"<text class="number" x="32" y="{}">{}<tspan class="unit" dx="8">{}</tspan></text>"#,
                    y+45,escape(num),escape(unit)).unwrap();
            } else {
                d.field("hero", 32, y + 38, 352., &stat.value);
            }
        }
        for (i, row) in self.rows.iter().enumerate() {
            let y = bottom + (2 * i + 1) * details / (2 * self.rows.len());
            write!(
                d.body,
                r##"<g transform="translate(0 {y})"><use xlink:href="#ic-{}" x="32" y="-12"/>"##,
                row.icon
            )
            .unwrap();
            let left = if row.key.chars().count() > 5 {
                210
            } else if row.key.chars().count() > 2 {
                167
            } else {
                126
            };
            d.field("key muted", 69, 7, (left - 80) as f32, row.key);
            if row.icon == "slots" && !self.slots.is_empty() {
                for (i, (slot, used)) in self.slots.iter().enumerate() {
                    let x = 577 - (self.slots.len() - i) * 58;
                    let (bg, fg) = if *used {
                        (active, base)
                    } else {
                        (muted, if self.dark { "#babac0" } else { "#55555d" })
                    };
                    write!(d.body, r#"<g transform="translate({x} -16)"><rect width="49" height="32" rx="7" fill="{bg}"/><text class="tag" x="24.5" y="21" fill="{fg}">{}</text>"#,escape(slot)).unwrap();
                    if *used {
                        let line = if self.dark { "#805b22" } else { "#e6c58e" };
                        write!(d.body,r#"<rect x="16.5" y="25" width="16" height="2.5" rx="1.25" fill="{line}"/>"#).unwrap();
                    }
                    d.body.push_str("</g>");
                }
            } else {
                let mut right = 568;
                if row.icon == "die" && !self.annotation.is_empty() {
                    right = 476;
                    write!(d.body,r#"<rect x="489" y="-14" width="79" height="28" rx="6" fill="{badge}"/><text class="tag" x="528.5" y="5" fill="{ink}">{}</text>"#,self.annotation).unwrap();
                }
                d.field("value", right, 7, (right - left) as f32, &row.value);
            }
            d.body.push_str("</g>");
        }
        d.field("small muted", 32, 577, 180., self.footer);
        d.field("small muted end", 568, 577, 325., &self.bios);
        d.body.push_str("</g>");
        d
    }

    pub fn render(&self, preview_side: u32) -> Result<(Pixmap, Pixmap), String> {
        let tree = self.drawing().tree(&self.stats[0].title)?;
        // Slint's software renderer uses nearest-neighbour sampling. Rasterize
        // the same paths at the panel's physical resolution for small text.
        let rasterize = |side| -> Result<Pixmap, String> {
            let mut pixels = Pixmap::new(side, side).ok_or("Invalid card dimensions")?;
            let scale = side as f32 / tree.size().width();
            resvg::render(
                &tree,
                Transform::from_scale(scale, scale),
                &mut pixels.as_mut(),
            );
            Ok(pixels)
        };
        Ok((rasterize(SIDE)?, rasterize(preview_side.clamp(1, SIDE))?))
    }
}

pub fn preview(pixels: &Pixmap) -> slint::Image {
    slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(
        pixels.data(),
        pixels.width(),
        pixels.height(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Snapshot;

    #[test]
    fn chinese_card_title_has_no_missing_glyphs() {
        let card = Card::new(&Snapshot::default(), &Default::default(), true, false);
        let mut drawing = Drawing::default();
        drawing.field("title", 32, 49, 300., card.title);
        let tree = drawing.tree("").unwrap();
        let Some(usvg::Node::Text(title)) = tree.node_by_id("f0") else {
            panic!("Missing card title");
        };
        let glyphs = title.layouted().iter().flat_map(|s| &s.positioned_glyphs);
        assert_eq!(glyphs.clone().count(), card.title.chars().count());
        for glyph in glyphs {
            assert_ne!(glyph.id.0, 0, "Missing glyph for {:?}", glyph.text);
        }
    }

    #[test]
    fn sparse_cards_render_with_zero_or_one_detail_row() {
        let mut state = Snapshot::default();
        state.cpu.model = "CPU model".into();
        let cpu = Card::new(&state, &Default::default(), false, true);
        assert!(cpu.rows.is_empty());
        assert!(!cpu.text().contains("GPU"));
        assert_eq!(cpu.visible_stats().count(), 1);
        cpu.drawing().tree("").unwrap();

        state.cpu.model.clear();
        state.motherboard.model = "Mainboard".into();
        let board = Card::new(&state, &Default::default(), true, false);
        assert_eq!(board.rows.len(), 1);
        assert!(board.text().contains("Mainboard"));
        assert_eq!(board.visible_stats().count(), 0);
        board.drawing().tree("").unwrap();
    }

    #[test]
    fn dynamic_text_cannot_add_svg_elements_or_override_the_template() {
        let mut s = Snapshot::default();
        s.cpu.model = "CPU & GPU </text><image href='private'/>".into();
        s.motherboard.model = "Model".repeat(100);
        let card = Card::new(&s, &Default::default(), false, true);
        let drawing = card.drawing();
        assert!(drawing.body.contains("CPU &amp; GPU &lt;/text&gt;"));
        assert!(!drawing.body.contains("<image"));
        assert!(card.rows[0].value.len() <= 128);
        assert!(!drawing.body.contains("<!--card-->"));
    }
}
