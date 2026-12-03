//! Low-level `tiny-skia` + `ab_glyph` drawing helpers with embedded Archivo typography.

use std::sync::OnceLock;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use rhea_core::Color;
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

    pub fn fill_bottom_round_rect(&mut self, r: Rect, radius: f32, color: Color) {
        let Some(path) = partial_rounded_rect_path(
            r.x * self.scale,
            r.y * self.scale,
            r.w * self.scale,
            r.h * self.scale,
            0.0,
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

    pub fn fill_top_round_rect(&mut self, r: Rect, radius: f32, color: Color) {
        let Some(path) = partial_rounded_rect_path(
            r.x * self.scale,
            r.y * self.scale,
            r.w * self.scale,
            r.h * self.scale,
            radius * self.scale,
            0.0,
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

    pub fn fill_triangle(&mut self, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), color: Color) {
        let mut pb = PathBuilder::new();
        pb.move_to(p0.0 * self.scale, p0.1 * self.scale);
        pb.line_to(p1.0 * self.scale, p1.1 * self.scale);
        pb.line_to(p2.0 * self.scale, p2.1 * self.scale);
        pb.close();
        let Some(path) = pb.finish() else { return };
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

    pub fn stroke_polyline(&mut self, pts: &[(f32, f32)], width: f32, color: Color) {
        if pts.len() < 2 {
            return;
        }
        let mut pb = PathBuilder::new();
        pb.move_to(pts[0].0 * self.scale, pts[0].1 * self.scale);
        for &(x, y) in &pts[1..] {
            pb.line_to(x * self.scale, y * self.scale);
        }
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

    #[allow(clippy::too_many_arguments)]
    pub fn stroke_arc(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        start_rad: f32,
        end_rad: f32,
        width: f32,
        color: Color,
    ) {
        let steps = 20usize;
        let mut pb = PathBuilder::new();
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let a = start_rad + (end_rad - start_rad) * t;
            let x = (cx + radius * a.cos()) * self.scale;
            let y = (cy + radius * a.sin()) * self.scale;
            if i == 0 {
                pb.move_to(x, y);
            } else {
                pb.line_to(x, y);
            }
        }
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

    pub fn fit_text_ellipsis(
        &self,
        text: &str,
        max_w: f32,
        size_px: f32,
        weight: FontWeight,
    ) -> String {
        if self.measure_text(text, size_px, weight) <= max_w {
            return text.to_string();
        }
        let ell_w = self.measure_text("…", size_px, weight);
        if max_w <= ell_w {
            return "…".to_string();
        }
        let mut out = String::new();
        for ch in text.chars() {
            let mut cand = out.clone();
            cand.push(ch);
            if self.measure_text(&cand, size_px, weight) + ell_w > max_w {
                break;
            }
            out = cand;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
        out
    }

    /// Draws Rhea's miniature split-R + replay arc + concentric red tally inside a `size x size` tile.
    pub fn draw_rhea_mark(&mut self, x: f32, y: f32, size: f32, tile_color: Color, red: Color) {
        self.fill_round_rect(Rect::new(x, y, size, size), size * 0.225, tile_color);
        let arc_col = Color::rgb(0x4A, 0x4A, 0x4A);
        self.stroke_arc(
            x + size * 0.50,
            y + size * 0.50,
            size * 0.408,
            -1.18,
            4.34,
            (size * 0.040).max(1.0),
            arc_col,
        );
        // Map 1024x1024 icon coordinates (tile 32..992 = 960) into `size x size`.
        let tx = |svg_x: f32| (x + (svg_x - 32.0) / 960.0 * size) * self.scale;
        let ty = |svg_y: f32| (y + (svg_y - 32.0) / 960.0 * size) * self.scale;

        let r_col = Color::rgb(255, 255, 255);
        let sw_px = (size * 0.075).max(1.4) * self.scale;
        let mut paint = Paint::default();
        paint.set_color(Self::skia_color(r_col));
        paint.anti_alias = true;
        let stroke = Stroke {
            width: sw_px,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };

        // Vertical stem + rounded upper bowl (cubic approximation of r=122 semicircle).
        let k = 122.0 * 0.552_284_8;
        let mut pb = PathBuilder::new();
        pb.move_to(tx(354.0), ty(750.0));
        pb.line_to(tx(354.0), ty(274.0));
        pb.line_to(tx(544.0), ty(274.0));
        pb.cubic_to(
            tx(544.0 + k),
            ty(274.0),
            tx(666.0),
            ty(396.0 - k),
            tx(666.0),
            ty(396.0),
        );
        pb.cubic_to(
            tx(666.0),
            ty(396.0 + k),
            tx(544.0 + k),
            ty(518.0),
            tx(544.0),
            ty(518.0),
        );
        pb.line_to(tx(354.0), ty(518.0));
        // Split diagonal leg.
        pb.move_to(tx(523.0), ty(614.0));
        pb.line_to(tx(669.0), ty(750.0));
        if let Some(path) = pb.finish() {
            self.pixmap
                .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }

        // Concentric broadcast REC tally inside the R bowl.
        let cx = x + (500.0 - 32.0) / 960.0 * size;
        let cy = y + (396.0 - 32.0) / 960.0 * size;
        self.stroke_circle(cx, cy, size * 0.056, (size * 0.020).max(0.9), red);
        self.fill_circle(cx, cy, size * 0.026, red);
    }
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    partial_rounded_rect_path(x, y, w, h, r, r)
}

fn partial_rounded_rect_path(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r_top: f32,
    r_bot: f32,
) -> Option<tiny_skia::Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let rt = r_top.min(w * 0.5).min(h * 0.5).max(0.0);
    let rb = r_bot.min(w * 0.5).min(h * 0.5).max(0.0);
    let kt = rt * 0.552_284_8;
    let kb = rb * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x + rt, y);
    pb.line_to(x + w - rt, y);
    if rt > 0.0 {
        pb.cubic_to(x + w - rt + kt, y, x + w, y + rt - kt, x + w, y + rt);
    }
    pb.line_to(x + w, y + h - rb);
    if rb > 0.0 {
        pb.cubic_to(
            x + w,
            y + h - rb + kb,
            x + w - rb + kb,
            y + h,
            x + w - rb,
            y + h,
        );
    }
    pb.line_to(x + rb, y + h);
    if rb > 0.0 {
        pb.cubic_to(x + rb - kb, y + h, x, y + h - rb + kb, x, y + h - rb);
    }
    pb.line_to(x, y + rt);
    if rt > 0.0 {
        pb.cubic_to(x, y + rt - kt, x + rt - kt, y, x + rt, y);
    }
    pb.close();
    pb.finish()
}
