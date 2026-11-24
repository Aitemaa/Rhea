//! Low-level `tiny-skia` + `ab_glyph` drawing helpers with embedded Archivo typography.

use std::sync::OnceLock;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use karec_core::Color;
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

static ARCHIVO_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/Archivo-Regular.ttf");
static ARCHIVO_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/Archivo-Medium.ttf");
static ARCHIVO_SEMIBOLD: &[u8] =
    include_bytes!("../../../assets/fonts/ArchivoSemiExpanded-SemiBold.ttf");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontWeight {
    Regular,
    Medium,
    SemiBold,
}

pub struct FontSet {
    regular: FontRef<'static>,
    medium: FontRef<'static>,
    semibold: FontRef<'static>,
}

impl FontSet {
    pub fn global() -> &'static Self {
        static FONTS: OnceLock<FontSet> = OnceLock::new();
        FONTS.get_or_init(|| Self {
            regular: FontRef::try_from_slice(ARCHIVO_REGULAR)
                .expect("embedded Archivo-Regular.ttf is valid"),
            medium: FontRef::try_from_slice(ARCHIVO_MEDIUM)
                .expect("embedded Archivo-Medium.ttf is valid"),
            semibold: FontRef::try_from_slice(ARCHIVO_SEMIBOLD)
                .expect("embedded ArchivoSemiExpanded-SemiBold.ttf is valid"),
        })
    }

    pub fn get(&self, weight: FontWeight) -> &FontRef<'static> {
        match weight {
            FontWeight::Regular => &self.regular,
            FontWeight::Medium => &self.medium,
            FontWeight::SemiBold => &self.semibold,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

pub struct Canvas<'a> {
    pub pixmap: &'a mut Pixmap,
    pub scale: f32,
}

impl<'a> Canvas<'a> {
    pub fn new(pixmap: &'a mut Pixmap, scale: f32) -> Self {
        Self {
            pixmap,
            scale: scale.max(0.5),
        }
    }

    fn skia_color(c: Color) -> tiny_skia::Color {
        tiny_skia::Color::from_rgba8(c.r, c.g, c.b, c.a)
    }

    pub fn clear(&mut self, color: Color) {
        self.pixmap.fill(Self::skia_color(color));
    }

    pub fn fill_rect(&mut self, r: Rect, color: Color) {
        let Some(rect) = tiny_skia::Rect::from_xywh(
            r.x * self.scale,
            r.y * self.scale,
            r.w * self.scale,
            r.h * self.scale,
        ) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color(Self::skia_color(color));
        paint.anti_alias = true;
        self.pixmap
            .fill_rect(rect, &paint, Transform::identity(), None);
    }

    pub fn fill_round_rect(&mut self, r: Rect, radius: f32, color: Color) {
        let Some(path) = rounded_rect_path(
            r.x * self.scale,
            r.y * self.scale,
            r.w * self.scale,
            r.h * self.scale,
            radius * self.scale,
        ) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color(Self::skia_color(color));
        paint.anti_alias = true;
        self.pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    pub fn stroke_round_rect(&mut self, r: Rect, radius: f32, width: f32, color: Color) {
        let inset = 0.5 * width;
        let Some(path) = rounded_rect_path(
            (r.x + inset) * self.scale,
            (r.y + inset) * self.scale,
            (r.w - width).max(1.0) * self.scale,
            (r.h - width).max(1.0) * self.scale,
            (radius - inset).max(0.0) * self.scale,
        ) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color(Self::skia_color(color));
        paint.anti_alias = true;
        let stroke = Stroke {
            width: width * self.scale,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        self.pixmap
            .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: Color) {
        let Some(path) =
            PathBuilder::from_circle(cx * self.scale, cy * self.scale, radius * self.scale)
        else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color(Self::skia_color(color));
        paint.anti_alias = true;
        self.pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    pub fn stroke_circle(&mut self, cx: f32, cy: f32, radius: f32, width: f32, color: Color) {
        let Some(path) =
            PathBuilder::from_circle(cx * self.scale, cy * self.scale, radius * self.scale)
        else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color(Self::skia_color(color));
        paint.anti_alias = true;
        let stroke = Stroke {
            width: width * self.scale,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        self.pixmap
            .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    pub fn stroke_line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: Color) {
        let mut pb = PathBuilder::new();
        pb.move_to(x1 * self.scale, y1 * self.scale);
        pb.line_to(x2 * self.scale, y2 * self.scale);
        let Some(path) = pb.finish() else { return };
        let mut paint = Paint::default();
        paint.set_color(Self::skia_color(color));
        paint.anti_alias = true;
        let stroke = Stroke {
            width: width * self.scale,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        self.pixmap
            .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    pub fn measure_text(&self, text: &str, size_px: f32, weight: FontWeight) -> f32 {
        let font = FontSet::global().get(weight);
        let scaled = font.as_scaled(PxScale::from(size_px));
        let mut w = 0.0f32;
        let mut prev = None;
        for ch in text.chars() {
            let gid = font.glyph_id(ch);
            if let Some(p) = prev {
                w += scaled.kern(p, gid);
            }
            w += scaled.h_advance(gid);
            prev = Some(gid);
        }
        w
    }

    pub fn draw_text(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        size_px: f32,
        weight: FontWeight,
        color: Color,
    ) {
        let font = FontSet::global().get(weight);
        let px_size = size_px * self.scale;
        let scaled = font.as_scaled(PxScale::from(px_size));
        let baseline = y * self.scale + scaled.ascent();
        let mut pen_x = x * self.scale;
        let mut prev = None;

        let pix_w = self.pixmap.width() as i32;
        let pix_h = self.pixmap.height() as i32;
        let data = self.pixmap.data_mut();

        for ch in text.chars() {
            let gid = font.glyph_id(ch);
            if let Some(p) = prev {
                pen_x += scaled.kern(p, gid);
            }
            let glyph = gid
                .with_scale_and_position(PxScale::from(px_size), ab_glyph::point(pen_x, baseline));
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                let min_x = bounds.min.x.floor() as i32;
                let min_y = bounds.min.y.floor() as i32;
                outlined.draw(|gx, gy, cov| {
                    let px = min_x + gx as i32;
                    let py = min_y + gy as i32;
                    if px < 0 || py < 0 || px >= pix_w || py >= pix_h {
                        return;
                    }
                    let alpha = (cov * (color.a as f32 / 255.0)).clamp(0.0, 1.0);
                    if alpha <= 0.004 {
                        return;
                    }
                    let idx = ((py * pix_w + px) * 4) as usize;
                    // tiny-skia stores premultiplied RGBA8.
                    let inv = 1.0 - alpha;
                    let sr = color.r as f32 * alpha;
                    let sg = color.g as f32 * alpha;
                    let sb = color.b as f32 * alpha;
                    let sa = 255.0 * alpha;

                    data[idx] = (sr + data[idx] as f32 * inv).min(255.0) as u8;
                    data[idx + 1] = (sg + data[idx + 1] as f32 * inv).min(255.0) as u8;
                    data[idx + 2] = (sb + data[idx + 2] as f32 * inv).min(255.0) as u8;
                    data[idx + 3] = (sa + data[idx + 3] as f32 * inv).min(255.0) as u8;
                });
            }
            pen_x += scaled.h_advance(gid);
            prev = Some(gid);
        }
    }

    pub fn draw_text_centered(
        &mut self,
        text: &str,
        rect: Rect,
        size_px: f32,
        weight: FontWeight,
        color: Color,
    ) {
        let tw = self.measure_text(text, size_px, weight);
        let x = rect.x + (rect.w - tw) * 0.5;
        let y = rect.y + (rect.h - size_px * 1.12) * 0.5;
        self.draw_text(text, x, y, size_px, weight, color);
    }

    /// Draws Karec's miniature split-K + concentric red REC badge inside a `size x size` tile.
    pub fn draw_karec_mark(&mut self, x: f32, y: f32, size: f32, tile_color: Color, red: Color) {
        self.fill_round_rect(Rect::new(x, y, size, size), size * 0.22, tile_color);
        let k_col = Color::rgb(255, 255, 255);
        let sw = (size * 0.082).max(1.5);
        let x_stem = x + size * 0.31;
        let y_top = y + size * 0.25;
        let y_bot = y + size * 0.75;
        let x_split = x + size * 0.49;
        let x_right = x + size * 0.69;
        self.stroke_line(x_stem, y_top, x_stem, y_bot, sw, k_col);
        self.stroke_line(x_split, y + size * 0.43, x_right, y_top, sw, k_col);
        self.stroke_line(x_split, y + size * 0.57, x_right, y_bot, sw, k_col);
        let cx = x + size * 0.415;
        let cy = y + size * 0.50;
        self.stroke_circle(cx, cy, size * 0.068, (size * 0.022).max(1.0), red);
        self.fill_circle(cx, cy, size * 0.030, red);
    }
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}
