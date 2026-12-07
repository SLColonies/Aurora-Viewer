//! N'Ko (U+07C0–U+07FF) drawn as the Legacy Viewer draws it: one DejaVu Sans
//! glyph per character, left to right, with no shaping.
//!
//! The Legacy Viewer's first font is DejaVu Sans (`<font name="default">` in
//! indra/newview/skins/default/xui/en/fonts.xml), which has the N'Ko letters,
//! and LLFontGL::render puts each character's glyph after the previous one:
//! no right-to-left order, no joining. Scripted "alien language" HUDs rely on
//! exactly that. They speak in N'Ko letters, which residents of the Legacy
//! Viewer see as a row of angular alien glyphs, words in reading order. egui
//! shapes text instead: an N'Ko run from a system font is reversed and joined
//! into ordinary N'Ko writing, and the alien text becomes Mandinka-looking
//! script read from the wrong end.
//!
//! A priority `GlyphRasterizer` gets every N'Ko cluster before any font, so
//! egui lays it out as one glyph after another, like the Legacy Viewer. The
//! text itself is left alone: copy, selection and the chat log keep the
//! characters that were said. The glyphs come from a subset of DejaVu Sans
//! 2.37 holding only this block (assets/fonts/DejaVuSans-NKo.ttf, 14 KB).

use std::sync::atomic::{AtomicU32, Ordering};

use resvg::tiny_skia;

static DEJAVU_NKO_TTF: &[u8] = include_bytes!("../../../assets/fonts/DejaVuSans-NKo.ttf");

/// Identifies the rasterizer in egui (adding it twice is a no-op).
const KEY: &str = "aurora_viewer::ui::fonts::nko";

/// The interface's text scale (`fonts::scale`): egui applies it to the font
/// faces, which a rasterizer never sees.
static SCALE: AtomicU32 = AtomicU32::new(f32::to_bits(1.0));
/// The interface font's `y_offset_factor`: its glyphs move by that much,
/// rasterized ones sit on its unmoved baseline unless they move too.
static SHIFT: AtomicU32 = AtomicU32::new(f32::to_bits(0.0));

fn load(cell: &AtomicU32) -> f32 {
    f32::from_bits(cell.load(Ordering::Relaxed))
}

/// Install the rasterizer (once per context), with the text scale and the
/// baseline shift of the interface font being installed. Fonts are set
/// again whenever these change, which also empties egui's cache of
/// rasterized clusters.
pub fn install(ctx: &egui::Context, scale: f32, primary_shift: f32) {
    SCALE.store(scale.to_bits(), Ordering::Relaxed);
    SHIFT.store(primary_shift.to_bits(), Ordering::Relaxed);
    ctx.add_glyph_rasterizer(
        egui::epaint::text::GlyphRasterizer::new(KEY, |request| {
            rasterize(request.cluster, request.font_size_px * load(&SCALE), load(&SHIFT))
        })
        .with_priority(egui::epaint::text::FontPriority::Highest),
    );
}

fn face() -> Option<ttf_parser::Face<'static>> {
    ttf_parser::Face::parse(DEJAVU_NKO_TTF, 0).ok()
}

/// A character of the N'Ko block: drawn here, and read from left to right
/// by `ui::bidi`, both as in the Legacy Viewer.
pub fn is_nko(c: char) -> bool {
    ('\u{07C0}'..='\u{07FF}').contains(&c)
}

/// The glyphs of `cluster`, when it is N'Ko and the subset has all of them.
fn glyphs(face: &ttf_parser::Face<'_>, cluster: &str) -> Option<Vec<ttf_parser::GlyphId>> {
    if cluster.is_ascii() || !cluster.chars().all(is_nko) {
        return None;
    }
    cluster.chars().map(|c| face.glyph_index(c)).collect()
}

struct Outline<'a> {
    path: &'a mut tiny_skia::PathBuilder,
    /// Font units to pixels.
    k: f32,
    /// Pen position, in pixels.
    x: f32,
}

impl Outline<'_> {
    fn p(&self, x: f32, y: f32) -> (f32, f32) {
        (self.x + x * self.k, -y * self.k)
    }
}

impl ttf_parser::OutlineBuilder for Outline<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.p(x, y);
        self.path.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.p(x, y);
        self.path.line_to(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let ((x1, y1), (x, y)) = (self.p(x1, y1), self.p(x, y));
        self.path.quad_to(x1, y1, x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let ((x1, y1), (x2, y2), (x, y)) = (self.p(x1, y1), self.p(x2, y2), self.p(x, y));
        self.path.cubic_to(x1, y1, x2, y2, x, y);
    }
    fn close(&mut self) {
        self.path.close();
    }
}

/// `cluster` at `size_px` (text scale included), moved down by `shift`
/// times the size like the interface font, or `None` for anything that is
/// not N'Ko: the fonts draw it as usual.
fn rasterize(cluster: &str, size_px: f32, shift: f32) -> Option<egui::epaint::text::RasterizedGlyph> {
    let face = face()?;
    let glyphs = glyphs(&face, cluster)?;
    if !(size_px.is_finite() && size_px > 0.0) {
        return None;
    }
    let mut path = tiny_skia::PathBuilder::new();
    let mut outline = Outline {
        path: &mut path,
        k: size_px / f32::from(face.units_per_em()),
        x: 0.0,
    };
    // each character after the previous one, combining marks included: the
    // tone marks have no advance and land on the letter before them
    for glyph in glyphs {
        face.outline_glyph(glyph, &mut outline);
        outline.x += f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * outline.k;
    }
    let advance_px = outline.x;
    let bitmap = path
        .finish()
        .and_then(|path| coverage(&path))
        .map(|(image, left, top)| egui::epaint::text::GlyphBitmap {
            image,
            offset_px: egui::vec2(left, top + shift * size_px),
            is_color: false,
        });
    Some(egui::epaint::text::RasterizedGlyph {
        // an outline-less cluster still takes its place
        bitmap: bitmap.unwrap_or_else(|| egui::epaint::text::GlyphBitmap {
            image: egui::ColorImage::new([0, 0], Vec::new()),
            offset_px: egui::Vec2::ZERO,
            is_color: false,
        }),
        advance_px,
    })
}

/// White coverage of `path` (pixels, y down from the baseline), with the
/// position of its top-left pixel.
fn coverage(path: &tiny_skia::Path) -> Option<(egui::ColorImage, f32, f32)> {
    let bounds = path.bounds();
    let (left, top) = (bounds.left().floor(), bounds.top().floor());
    let width = (bounds.right().ceil() - left) as u32 + 1;
    let height = (bounds.bottom().ceil() - top) as u32 + 1;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    let paint = tiny_skia::Paint {
        anti_alias: true,
        ..Default::default()
    };
    pixmap.fill_path(
        path,
        &paint,
        tiny_skia::FillRule::Winding,
        tiny_skia::Transform::from_translate(-left, -top),
        None,
    );
    let pixels = pixmap
        .pixels()
        .iter()
        .map(|px| egui::Color32::from_rgba_premultiplied(px.red(), px.green(), px.blue(), px.alpha()))
        .collect();
    Some((egui::ColorImage::new([width as usize, height as usize], pixels), left, top))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the "Interloper" HUD says for "i use firestorm".
    const ALIEN: &str = "ߌ ߎߛߍ ߝߌߙߍߛߕߏߙߡ";

    fn galley(text: &str) -> std::sync::Arc<egui::Galley> {
        let ctx = egui::Context::default();
        install(&ctx, 1.0, 0.0);
        let mut galley = None;
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            galley = Some(ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), egui::FontId::proportional(14.0), egui::Color32::WHITE)));
        });
        galley.expect("laid out")
    }

    #[test]
    fn the_subset_has_every_letter_the_legacy_viewer_draws() {
        let face = face().expect("embedded font parses");
        let covered = ('\u{07C0}'..='\u{07FF}').filter(|&c| face.glyph_index(c).is_some()).count();
        // DejaVu Sans 2.37 has 54 of the block's 64 code points (59 assigned)
        assert_eq!(covered, 54);
        for c in ALIEN.chars().filter(|c| *c != ' ') {
            assert!(face.glyph_index(c).is_some(), "{c:?}");
        }
    }

    #[test]
    fn only_nko_clusters_are_taken() {
        let face = face().expect("embedded font parses");
        assert!(glyphs(&face, "ߌ").is_some());
        assert!(glyphs(&face, "ߛ\u{07EB}").is_some(), "a letter with its tone mark");
        for other in ["a", " ", "ب", "א", "ߛa", "\u{07FB}"] {
            assert!(glyphs(&face, other).is_none(), "{other:?}");
        }
    }

    /// The point of the module: the letters stay in reading order, left to
    /// right, one glyph per character, where egui's shaping reverses them.
    #[test]
    fn nko_is_laid_out_left_to_right_one_glyph_per_character() {
        let galley = galley(ALIEN);
        let row = &galley.rows[0];
        assert_eq!(row.glyphs.len(), ALIEN.chars().count());
        let chars: String = row.glyphs.iter().map(|g| g.chr).collect();
        assert_eq!(chars, ALIEN, "glyphs in the order of the text");
        let xs: Vec<f32> = row.glyphs.iter().map(|g| g.pos.x).collect();
        assert!(xs.windows(2).all(|w| w[0] < w[1]), "each glyph right of the previous one: {xs:?}");
        assert!(
            row.glyphs.iter().filter(|g| g.chr != ' ').all(|g| !g.uv_rect.is_nothing()),
            "every letter drawn"
        );
    }

    #[test]
    fn the_rasterized_glyph_has_dejavu_s_advance_and_sits_on_the_baseline() {
        let face = face().expect("embedded font parses");
        let ka = face.glyph_index('ߞ').expect("ka");
        let expected = f32::from(face.glyph_hor_advance(ka).unwrap_or(0)) * 20.0 / f32::from(face.units_per_em());
        let glyph = rasterize("ߞ", 20.0, 0.0).expect("drawn");
        assert!((glyph.advance_px - expected).abs() < 1e-3);
        let [w, h] = glyph.bitmap.image.size;
        assert!(w > 4 && h > 4, "{w}x{h}");
        // N'Ko letters stand on the baseline: the bitmap ends at about y = 0
        let bottom = glyph.bitmap.offset_px.y + h as f32;
        assert!((-1.0..=3.0).contains(&bottom), "bottom {bottom}");
    }
}
