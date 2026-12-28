//! Text measuring and glyph drawing with the embedded Archivo fonts.
//!
//! Font lookups and rasterized glyphs are cached, because the window redraws many times a second
//! while the level meters move.

use std::cell::RefCell;
use std::collections::HashMap;

use ab_glyph::{Font, FontRef, GlyphId, PxScale, point};

static REGULAR: &[u8] = include_bytes!("../../../assets/fonts/Archivo-Regular.ttf");
static MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/Archivo-Medium.ttf");
static SEMIBOLD: &[u8] = include_bytes!("../../../assets/fonts/ArchivoSemiExpanded-SemiBold.ttf");

const MAX_CACHED_GLYPHS: usize = 4_000;
/// Horizontal positions per pixel that get their own rasterization.
const SUBPIXEL_STEPS: f32 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontWeight {
    Regular,
    Medium,
    SemiBold,
}

/// A rasterized glyph; `left` and `top` are relative to the pen position on the baseline.
struct Raster {
    left: i32,
    top: i32,
    width: usize,
    coverage: Vec<u8>,
}

struct Face {
    font: FontRef<'static>,
    height: f32,
    ascent: f32,
    /// Every digit takes this width, so changing numbers do not move the text around them.
    figure: f32,
    glyphs: HashMap<char, (GlyphId, f32)>,
    kerning: HashMap<(GlyphId, GlyphId), f32>,
    rasters: HashMap<(GlyphId, u32, u8), Option<Raster>>,
}

thread_local! {
    static FACES: RefCell<[Face; 3]> = RefCell::new([REGULAR, MEDIUM, SEMIBOLD].map(Face::new));
}

fn with_face<T>(weight: FontWeight, work: impl FnOnce(&mut Face) -> T) -> T {
    FACES.with_borrow_mut(|faces| work(&mut faces[weight as usize]))
}

impl Face {
    fn new(data: &'static [u8]) -> Self {
        let font = FontRef::try_from_slice(data).expect("embedded font is valid");
        let figure = ('0'..='9')
            .map(|d| font.h_advance_unscaled(font.glyph_id(d)))
            .fold(0.0, f32::max);
        Self {
            height: font.height_unscaled(),
            ascent: font.ascent_unscaled(),
            figure,
            font,
            glyphs: HashMap::new(),
            kerning: HashMap::new(),
            rasters: HashMap::new(),
        }
    }

    /// Calls `place` with every glyph and its pen position in font units; returns the width.
    fn layout(&mut self, text: &str, mut place: impl FnMut(&mut Self, GlyphId, f32)) -> f32 {
        let mut pen = 0.0;
        let mut previous = None;
        for ch in text.chars() {
            let font = &self.font;
            let (id, advance) = *self.glyphs.entry(ch).or_insert_with(|| {
                let id = font.glyph_id(ch);
                (id, font.h_advance_unscaled(id))
            });
            if ch.is_ascii_digit() {
                let slack = (self.figure - advance) * 0.5;
                place(self, id, pen + slack);
                pen += self.figure;
                previous = None;
                continue;
            }
            if let Some(left) = previous {
                pen += *self
                    .kerning
                    .entry((left, id))
                    .or_insert_with(|| font.kern_unscaled(left, id));
            }
            place(self, id, pen);
            pen += advance;
            previous = Some(id);
        }
        pen
    }

    fn raster(&mut self, id: GlyphId, px: f32, step: u8) -> Option<&Raster> {
        if self.rasters.len() > MAX_CACHED_GLYPHS {
            self.rasters.clear();
        }
        let font = &self.font;
        self.rasters
            .entry((id, px.to_bits(), step))
            .or_insert_with(|| {
                let start = point(f32::from(step) / SUBPIXEL_STEPS, 0.0);
                let glyph = id.with_scale_and_position(PxScale::from(px), start);
                let outline = font.outline_glyph(glyph)?;
                let bounds = outline.px_bounds();
                let width = bounds.width().ceil() as usize;
                let height = bounds.height().ceil() as usize;
                let mut coverage = vec![0; width * height];
                outline.draw(|x, y, amount| {
                    if let Some(out) = coverage.get_mut(y as usize * width + x as usize) {
                        *out = (amount.clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                });
                Some(Raster {
                    left: bounds.min.x.floor() as i32,
                    top: bounds.min.y.floor() as i32,
                    width,
                    coverage,
                })
            })
            .as_ref()
    }
}

pub fn text_width(text: &str, size: f32, weight: FontWeight) -> f32 {
    with_face(weight, |face| {
        face.layout(text, |_, _, _| {}) * size / face.height
    })
}

/// The caret position closest to `x`, measured from the start of the text.
pub fn caret_at(text: &str, x: f32, size: f32, weight: FontWeight) -> usize {
    let mut before = 0.0;
    for (i, (at, ch)) in text.char_indices().enumerate() {
        let after = text_width(&text[..at + ch.len_utf8()], size, weight);
        if x < (before + after) * 0.5 {
            return i;
        }
        before = after;
    }
    text.chars().count()
}

/// Rasterizes `text` at pixel size `px` with its top left corner at (`x`, `y`), calling `span`
/// with the column, row and coverage of each run of pixels.
pub fn rasterize(
    text: &str,
    (x, y): (f32, f32),
    px: f32,
    weight: FontWeight,
    mut span: impl FnMut(i32, i32, &[u8]),
) {
    with_face(weight, |face| {
        let to_px = px / face.height;
        let baseline = (y + face.ascent * to_px).round() as i32;
        face.layout(text, |face, id, pen| {
            let at = ((x + pen * to_px) * SUBPIXEL_STEPS).round() / SUBPIXEL_STEPS;
            let step = (at.rem_euclid(1.0) * SUBPIXEL_STEPS) as u8;
            if let Some(glyph) = face.raster(id, px, step) {
                let left = at.floor() as i32 + glyph.left;
                for (row, line) in glyph.coverage.chunks_exact(glyph.width.max(1)).enumerate() {
                    span(left, baseline + glyph.top + row as i32, line);
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_share_one_width_so_clocks_do_not_wobble() {
        for weight in [
            FontWeight::Regular,
            FontWeight::Medium,
            FontWeight::SemiBold,
        ] {
            let widest = text_width("0:00", 30.0, weight);
            for text in ["1:11", "7:41", "8:88"] {
                assert!(
                    (text_width(text, 30.0, weight) - widest).abs() < 0.01,
                    "{text}"
                );
            }
        }
    }

    #[test]
    fn fonts_cover_every_symbol_the_window_shows() {
        for weight in [
            FontWeight::Regular,
            FontWeight::Medium,
            FontWeight::SemiBold,
        ] {
            with_face(weight, |face| {
                for ch in "×…“”·%+-’'()".chars() {
                    assert_ne!(face.font.glyph_id(ch), GlyphId(0), "{ch} in {weight:?}");
                }
            });
        }
    }

    #[test]
    fn carets_land_between_characters() {
        let width = |text| text_width(text, 14.0, FontWeight::Medium);
        let at = |x| caret_at("été 12", x, 14.0, FontWeight::Medium);
        assert_eq!(at(-5.0), 0);
        assert_eq!(at(width("été") + 0.1), 3);
        assert_eq!(at(500.0), 6);
    }
}
