//! Low-level `tiny-skia` drawing helpers.

use rhea_core::Color;
use tiny_skia::{
    FillRule, FilterQuality, LineCap, LineJoin, Paint, PathBuilder, Pattern, Pixmap, PixmapPaint,
    SpreadMode, Stroke, Transform,
};

use crate::text::{FontWeight, rasterize, text_width};

#[derive(Debug, Clone, Copy, PartialEq)]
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

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn center_y(&self) -> f32 {
        self.y + self.h * 0.5
    }

    pub fn inset(&self, by: f32) -> Self {
        Self::new(
            self.x + by,
            self.y + by,
            self.w - 2.0 * by,
            self.h - 2.0 * by,
        )
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

pub struct Canvas<'a> {
    pub pixmap: &'a mut Pixmap,
    pub scale: f32,
    /// Horizontal limits for text, so a long value cannot spill out of its field.
    pub text_bounds: Option<(f32, f32)>,
}

impl<'a> Canvas<'a> {
    pub fn new(pixmap: &'a mut Pixmap, scale: f32) -> Self {
        Self {
            pixmap,
            scale: scale.max(0.5),
            text_bounds: None,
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
        text_width(text, size_px, weight)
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
        let k = self.scale;
        let pix_w = self.pixmap.width() as i32;
        let pix_h = self.pixmap.height() as i32;
        let (left, right) = self.text_bounds.map_or((0, pix_w), |(l, r)| {
            let to_px = |v: f32| ((v * k).round() as i32).clamp(0, pix_w);
            (to_px(l), to_px(r))
        });
        let data = self.pixmap.data_mut();
        let ink = [color.r, color.g, color.b, 255].map(u32::from);
        rasterize(
            text,
            (x * k, y * k),
            size_px * k,
            weight,
            |start, row, line| {
                if row < 0 || row >= pix_h {
                    return;
                }
                for (i, &coverage) in line.iter().enumerate() {
                    let column = start + i as i32;
                    if coverage == 0 || column < left || column >= right {
                        continue;
                    }
                    let alpha = u32::from(coverage) * u32::from(color.a) / 255;
                    let at = ((row * pix_w + column) * 4) as usize;
                    // Premultiplied RGBA8.
                    for (out, ink) in data[at..at + 4].iter_mut().zip(ink) {
                        *out = ((ink * alpha + u32::from(*out) * (255 - alpha) + 127) / 255) as u8;
                    }
                }
            },
        );
    }

    /// Scales `image` to `r` with rounded corners, for repeated use with [`Self::draw_sprite`].
    pub fn sprite(&self, image: &Pixmap, r: Rect, radius: f32) -> Option<Pixmap> {
        let k = self.scale;
        let size = |v: f32| ((v * k).round() as u32).max(1);
        let mut sprite = Pixmap::new(size(r.w), size(r.h))?;
        let at_origin = Rect::new(0.0, 0.0, r.w, r.h);
        Canvas::new(&mut sprite, k).draw_image(image, at_origin, radius);
        Some(sprite)
    }

    pub fn draw_sprite(&mut self, sprite: &Pixmap, x: f32, y: f32) {
        self.pixmap.draw_pixmap(
            (x * self.scale).round() as i32,
            (y * self.scale).round() as i32,
            sprite.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    }

    fn draw_image(&mut self, image: &Pixmap, r: Rect, radius: f32) {
        let k = self.scale;
        let Some(path) = rounded_rect_path(r.x * k, r.y * k, r.w * k, r.h * k, radius * k) else {
            return;
        };
        let fit = Transform::from_row(
            r.w * k / image.width() as f32,
            0.0,
            0.0,
            r.h * k / image.height() as f32,
            r.x * k,
            r.y * k,
        );
        let paint = Paint {
            shader: Pattern::new(
                image.as_ref(),
                SpreadMode::Pad,
                FilterQuality::Bilinear,
                1.0,
                fit,
            ),
            anti_alias: true,
            ..Paint::default()
        };
        self.pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    /// Splits `text` into lines no wider than `max_w`.
    pub fn wrap_text(
        &self,
        text: &str,
        max_w: f32,
        size_px: f32,
        weight: FontWeight,
    ) -> Vec<String> {
        let mut lines = vec![String::new()];
        for word in text.split_whitespace() {
            let Some(line) = lines.last_mut() else { break };
            let joined = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if line.is_empty() || self.measure_text(&joined, size_px, weight) <= max_w {
                *line = joined;
            } else {
                lines.push(word.to_string());
            }
        }
        lines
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_keeps_every_word_within_the_width() {
        let mut pixmap = Pixmap::new(8, 8).unwrap();
        let canvas = Canvas::new(&mut pixmap, 1.0);
        let text = "Sharper than H.264 at the same size. Some browsers and apps can't play it.";
        let lines = canvas.wrap_text(text, 160.0, 12.5, FontWeight::Regular);
        assert!(lines.len() > 1);
        assert_eq!(lines.join(" "), text);
        for line in lines {
            assert!(canvas.measure_text(&line, 12.5, FontWeight::Regular) <= 160.0);
        }
    }
}
