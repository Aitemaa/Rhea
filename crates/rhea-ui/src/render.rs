//! Rhea landscape studio-deck HUD layout, interactive hit-testing, and offscreen PNG export.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use rhea_core::{
    AppState, AudioMixMode, Color, HotkeySlot, Palette, RADIUS_PANEL, RecorderMode,
    ResolutionPreset, RheaConfig, SHORTCUTS, ThemeMode, UiAction, VideoCodec, format_bytes,
    format_clock_mmss, format_duration_sec,
};
use tiny_skia::Pixmap;

use crate::draw::{Canvas, FontWeight, Rect};

pub const DEFAULT_WIDTH: u32 = 716;
pub const DEFAULT_HEIGHT: u32 = 572;

const HEADER_H: f32 = 46.0;
const RADIUS_SM: f32 = 7.0;
const RADIUS_CTRL: f32 = 8.0;
const RADIUS_BTN: f32 = 10.0;
const RADIUS_CARD: f32 = 12.0;
const CRASH_NOTICE: &str = "Rhea closed unexpectedly last time. Click here to save a debug report.";

#[derive(Debug, Clone)]
pub struct HitZone {
    pub rect: Rect,
    pub action: UiAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliderKind {
    DesktopVolume,
    MicVolume,
}

impl SliderKind {
    pub fn action(self, pct: u8) -> UiAction {
        let clamped = pct.min(RheaConfig::MAX_AUDIO_VOLUME_PCT);
        match self {
            Self::DesktopVolume => UiAction::SetDesktopVolumePct(clamped),
            Self::MicVolume => UiAction::SetMicVolumePct(clamped),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SliderZone {
    pub rect: Rect,
    pub track_x: f32,
    pub track_w: f32,
    pub kind: SliderKind,
}

impl SliderZone {
    /// Maps a logical pointer X coordinate to a recording volume percentage (`0..=200`),
    /// with a gentle snap to unity gain (`100%`) near the center tick mark.
    pub fn value_at_x(&self, x: f32) -> u8 {
        let t = ((x - self.track_x) / self.track_w.max(1.0)).clamp(0.0, 1.0);
        let pct = (t * RheaConfig::MAX_AUDIO_VOLUME_PCT as f32).round() as u8;
        if (98..=102).contains(&pct) {
            100
        } else {
            pct.min(RheaConfig::MAX_AUDIO_VOLUME_PCT)
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FrameLayout {
    pub hits: Vec<HitZone>,
    pub sliders: Vec<SliderZone>,
}

impl FrameLayout {
    pub fn hit_test(&self, x: f32, y: f32) -> Option<UiAction> {
        // Iterate in reverse so top-most overlays/buttons win.
        for h in self.hits.iter().rev() {
            if h.rect.contains(x, y) {
                return Some(h.action.clone());
            }
        }
        None
    }

    pub fn hit_slider(&self, x: f32, y: f32) -> Option<SliderZone> {
        for s in self.sliders.iter().rev() {
            if s.rect.contains(x, y) {
                return Some(*s);
            }
        }
        None
    }

    pub fn slider(&self, kind: SliderKind) -> Option<SliderZone> {
        self.sliders.iter().copied().find(|s| s.kind == kind)
    }
}

pub fn render_ui(
    pixmap: &mut Pixmap,
    state: &AppState,
    scale: f32,
    hover: Option<(f32, f32)>,
) -> FrameLayout {
    let pal = Palette::for_mode(state.theme);
    let logical_w = (pixmap.width() as f32 / scale).max(600.0);
    let logical_h = (pixmap.height() as f32 / scale).max(480.0);

    let mut canvas = Canvas::new(pixmap, scale);
    canvas.clear(pal.bg);

    let mut layout = FrameLayout::default();

    // 1. Flush Header Bar
    draw_header(&mut canvas, &mut layout, state, pal, logical_w, hover);

    // 2. Two-Column Studio Split
    let body_y = HEADER_H;
    let body_h = (logical_h - body_y).max(400.0);
    let right_w = (logical_w * 0.415).clamp(280.0, 316.0).round();
    let left_w = (logical_w - right_w).max(320.0);

    // Right inspector rail surface + vertical hairline divider
    let rail_rect = Rect::new(left_w, body_y, right_w, body_h);
    canvas.fill_rect(rail_rect, pal.panel);
    canvas.fill_rect(Rect::new(left_w, body_y, 1.0, body_h), pal.line);

    // Left Stage: Live Monitor + Spatially Stable Transport + Recent Clips
    let deck_rect = Rect::new(0.0, body_y, left_w, body_h);
    draw_left_deck(&mut canvas, &mut layout, state, pal, deck_rect, hover);

    // Right Inspector Rail: Quiet Capture Settings + Unified Audio Channels
    draw_right_rail(&mut canvas, &mut layout, state, pal, rail_rect, hover);

    // 3. Optional Shortcuts & Hotkeys Modal (`?`)
    if state.show_shortcuts {
        draw_shortcuts_modal(
            &mut canvas,
            &mut layout,
            state,
            pal,
            logical_w,
            logical_h,
            hover,
        );
    }

    layout
}

fn draw_header(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    state: &AppState,
    pal: &Palette,
    w: f32,
    hover: Option<(f32, f32)>,
) {
    c.fill_rect(Rect::new(0.0, 0.0, w, HEADER_H), pal.panel);
    c.fill_rect(Rect::new(0.0, HEADER_H - 1.0, w, 1.0), pal.line);

    let pad_x = 14.0;
    let mark_sz = 26.0;
    let mark_y = (HEADER_H - mark_sz) * 0.5;
    c.draw_rhea_mark(
        pad_x,
        mark_y,
        mark_sz,
        Color::rgb(0x22, 0x22, 0x22),
        pal.red,
    );

    let title_x = pad_x + mark_sz + 10.0;
    c.draw_text("RHEA", title_x, 15.0, 14.0, FontWeight::SemiBold, pal.text);

    // Live Mode Status Pill (`REPLAY` / `REC 00:42` / `SAVING` / `IDLE`)
    let pill_text = match state.mode {
        RecorderMode::Recording => format!(
            "REC {}",
            format_clock_mmss(state.stats.recording_elapsed_secs)
        ),
        other => other.badge_label().to_string(),
    };
    let pill_tw = c.measure_text(&pill_text, 10.5, FontWeight::SemiBold);
    let pill_w = pill_tw + 29.0;
    let pill_h = 22.0;
    let title_w = c.measure_text("RHEA", 14.0, FontWeight::SemiBold);
    let pill_rect = Rect::new(
        title_x + title_w + 11.0,
        (HEADER_H - pill_h) * 0.5,
        pill_w,
        pill_h,
    );

    let (pill_bg, pill_border, pill_fg) = match state.mode {
        RecorderMode::Recording => (
            pal.red
                .with_alpha(if pal.mode == ThemeMode::Dark { 36 } else { 26 }),
            pal.red.with_alpha(96),
            pal.red_text,
        ),
        RecorderMode::Armed | RecorderMode::Flushing => (pal.surface, pal.line_strong, pal.text),
        RecorderMode::Idle => (pal.surface, pal.line, pal.muted),
    };
    c.fill_round_rect(pill_rect, pill_h * 0.5, pill_bg);
    c.stroke_round_rect(pill_rect, pill_h * 0.5, 1.0, pill_border);

    let dot_x = pill_rect.x + 11.5;
    let dot_y = pill_rect.y + pill_h * 0.5;
    draw_tally_dot(c, dot_x, dot_y, state.mode, pal);

    c.draw_text(
        &pill_text,
        pill_rect.x + 20.5,
        pill_rect.y + 5.0,
        10.5,
        FontWeight::SemiBold,
        pill_fg,
    );

    // Right utility icon buttons: Folder (`O`), Theme, Shortcuts (`?`)
    let btn_sz = 28.0;
    let btn_y = (HEADER_H - btn_sz) * 0.5;
    let gap = 6.0;
    let help_rect = Rect::new(w - pad_x - btn_sz, btn_y, btn_sz, btn_sz);
    let theme_rect = Rect::new(help_rect.x - btn_sz - gap, btn_y, btn_sz, btn_sz);
    let folder_rect = Rect::new(theme_rect.x - btn_sz - gap, btn_y, btn_sz, btn_sz);

    draw_icon_btn(
        c,
        layout,
        folder_rect,
        HeaderIcon::Folder,
        UiAction::OpenClipsFolder,
        pal,
        hover,
    );
    draw_icon_btn(
        c,
        layout,
        theme_rect,
        match state.theme {
            ThemeMode::Dark => HeaderIcon::Sun,
            ThemeMode::Light => HeaderIcon::Moon,
        },
        UiAction::ToggleTheme,
        pal,
        hover,
    );
    draw_icon_btn(
        c,
        layout,
        help_rect,
        HeaderIcon::Help,
        UiAction::ToggleShortcuts,
        pal,
        hover,
    );
}

fn draw_tally_dot(c: &mut Canvas<'_>, cx: f32, cy: f32, mode: RecorderMode, pal: &Palette) {
    match mode {
        RecorderMode::Armed | RecorderMode::Flushing => {
            c.stroke_circle(cx, cy, 4.0, 1.2, pal.red);
            c.fill_circle(cx, cy, 1.8, pal.red);
        }
        RecorderMode::Recording => {
            c.fill_circle(cx, cy, 3.2, pal.red);
        }
        RecorderMode::Idle => {
            c.fill_circle(cx, cy, 2.8, pal.faint);
        }
    }
}

#[derive(Clone, Copy)]
enum HeaderIcon {
    Folder,
    Sun,
    Moon,
    Help,
    Close,
}

fn draw_icon_btn(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    rect: Rect,
    icon: HeaderIcon,
    action: UiAction,
    pal: &Palette,
    hover: Option<(f32, f32)>,
) {
    let hovered = hover.is_some_and(|(hx, hy)| rect.contains(hx, hy));
    let bg = if hovered { pal.surface_2 } else { pal.surface };
    let border = if hovered { pal.line_strong } else { pal.line };
    let fg = if hovered { pal.text } else { pal.muted };

    c.fill_round_rect(rect, RADIUS_CTRL, bg);
    c.stroke_round_rect(rect, RADIUS_CTRL, 1.0, border);

    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;

    match icon {
        HeaderIcon::Help => {
            c.stroke_circle(cx, cy, 6.2, 1.35, fg);
            c.draw_text_centered("?", rect, 10.5, FontWeight::SemiBold, fg);
        }
        HeaderIcon::Close => {
            c.stroke_line(cx - 4.2, cy - 4.2, cx + 4.2, cy + 4.2, 1.5, fg);
            c.stroke_line(cx + 4.2, cy - 4.2, cx - 4.2, cy + 4.2, 1.5, fg);
        }
        HeaderIcon::Folder => {
            let x0 = cx - 6.2;
            let y0 = cy - 4.4;
            c.stroke_polyline(
                &[
                    (x0, y0 + 9.0),
                    (x0, y0),
                    (x0 + 4.4, y0),
                    (x0 + 6.0, y0 + 2.0),
                    (x0 + 12.4, y0 + 2.0),
                    (x0 + 12.4, y0 + 9.0),
                    (x0, y0 + 9.0),
                ],
                1.35,
                fg,
            );
        }
        HeaderIcon::Sun => {
            c.stroke_circle(cx, cy, 2.8, 1.35, fg);
            let rays = [
                (0.0f32, -1.0f32),
                (0.0, 1.0),
                (-1.0, 0.0),
                (1.0, 0.0),
                (-0.707, -0.707),
                (0.707, -0.707),
                (-0.707, 0.707),
                (0.707, 0.707),
            ];
            for (dx, dy) in rays {
                c.stroke_line(
                    cx + dx * 4.8,
                    cy + dy * 4.8,
                    cx + dx * 6.3,
                    cy + dy * 6.3,
                    1.25,
                    fg,
                );
            }
        }
        HeaderIcon::Moon => {
            c.fill_circle(cx - 0.5, cy, 5.0, fg);
            c.fill_circle(cx + 2.4, cy - 1.7, 4.3, bg);
        }
    }

    layout.hits.push(HitZone { rect, action });
}

fn draw_left_deck(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    state: &AppState,
    pal: &Palette,
    r: Rect,
    hover: Option<(f32, f32)>,
) {
    let pad = 14.0;
    let ix = r.x + pad;
    let iw = (r.w - pad * 2.0).max(260.0);
    let mut y = r.y + 13.0;

    // 1. Live Ring-Buffer Monitor
    let mon_h = 120.0;
    draw_monitor(c, state, pal, Rect::new(ix, y, iw, mon_h));
    y += mon_h + 11.0;

    // 2. Spatially Stable Transport Controls
    let tr_h = 38.0;
    draw_transport(c, layout, state, pal, Rect::new(ix, y, iw, tr_h), hover);
    y += tr_h + 11.0;

    // 3. Optional Inline Status / Diagnostic Toast Strip
    if let Some((msg, is_err)) = state
        .diagnostic_error
        .as_deref()
        .map(|e| (e, true))
        .or_else(|| {
            state
                .stats
                .last_status_message
                .as_deref()
                .map(|m| (m, false))
        })
        .or(state.previous_run_crashed.then_some((CRASH_NOTICE, true)))
    {
        let toast_h = 26.0;
        let toast_rect = Rect::new(ix, y, iw, toast_h);
        c.fill_round_rect(toast_rect, RADIUS_CTRL, pal.panel);
        c.stroke_round_rect(toast_rect, RADIUS_CTRL, 1.0, pal.line_strong);
        c.fill_circle(
            toast_rect.x + 11.0,
            toast_rect.y + toast_h * 0.5,
            3.0,
            if is_err { pal.amber } else { pal.red },
        );
        let fitted = c.fit_text_ellipsis(msg, iw - 28.0, 11.0, FontWeight::Regular);
        c.draw_text(
            &fitted,
            toast_rect.x + 20.0,
            toast_rect.y + 7.0,
            11.0,
            FontWeight::Regular,
            if is_err { pal.amber } else { pal.text },
        );
        if msg == CRASH_NOTICE {
            layout.hits.push(HitZone {
                rect: toast_rect,
                action: UiAction::SaveDebugReport,
            });
        }
        y += toast_h + 10.0;
    }

    // 4. Recent Clips List (fills remaining vertical space cleanly)
    let clips_h = (r.y + r.h - y - 12.0).max(120.0);
    draw_clips_section(c, layout, state, pal, Rect::new(ix, y, iw, clips_h), hover);
}

fn draw_monitor(c: &mut Canvas<'_>, state: &AppState, pal: &Palette, r: Rect) {
    c.fill_round_rect(r, RADIUS_CARD, pal.panel);

    let ix = r.x + 13.0;
    let iw = r.w - 26.0;

    let frac = if state.stats.buffer_cap_bytes > 0 {
        (state.stats.buffer_used_bytes as f32 / state.stats.buffer_cap_bytes as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // Top Readout Row
    let (big_text, big_size, big_color, unit_text) = match state.mode {
        RecorderMode::Armed | RecorderMode::Flushing => {
            let secs = if state.stats.buffer_duration_secs > 0.05 {
                state.stats.buffer_duration_secs
            } else {
                state.config.replay_seconds as f32 * frac
            };
            (
                format!("{secs:.1}s"),
                21.0,
                pal.text,
                format!("/ {}s ring", state.config.replay_seconds),
            )
        }
        RecorderMode::Recording => (
            format_clock_mmss(state.stats.recording_elapsed_secs),
            21.0,
            pal.text,
            "fMP4 streaming".to_string(),
        ),
        RecorderMode::Idle => (
            "STANDBY".to_string(),
            16.0,
            pal.muted,
            format!("{}s ring ready", state.config.replay_seconds),
        ),
    };

    let big_y = if state.mode == RecorderMode::Idle {
        r.y + 15.0
    } else {
        r.y + 11.0
    };
    c.draw_text(
        &big_text,
        ix,
        big_y,
        big_size,
        FontWeight::SemiBold,
        big_color,
    );
    let big_w = c.measure_text(&big_text, big_size, FontWeight::SemiBold);
    c.draw_text(
        &unit_text,
        ix + big_w + 7.0,
        r.y + 19.0,
        11.0,
        FontWeight::Regular,
        pal.muted,
    );

    // Right-aligned RAM & FPS telemetry
    let (ram_primary, ram_secondary, fps_meta) = match state.mode {
        RecorderMode::Recording => (
            format_bytes(state.stats.buffer_used_bytes as u64),
            " written".to_string(),
            format!(
                "{:.0} fps · {} Mbps · {} dropped",
                state.stats.fps,
                state.config.bitrate_kbps / 1000,
                state.stats.dropped_frames
            ),
        ),
        RecorderMode::Idle => (
            "0.0 MB".to_string(),
            format!(" / {}", format_bytes(state.stats.buffer_cap_bytes as u64)),
            "0% GPU · 0% CPU".to_string(),
        ),
        RecorderMode::Armed | RecorderMode::Flushing => (
            format_bytes(state.stats.buffer_used_bytes as u64),
            format!(" / {}", format_bytes(state.stats.buffer_cap_bytes as u64)),
            format!(
                "{:.0} fps · {} dropped",
                state.stats.fps, state.stats.dropped_frames
            ),
        ),
    };

    let sec_w = c.measure_text(&ram_secondary, 11.5, FontWeight::Regular);
    let pri_w = c.measure_text(&ram_primary, 11.5, FontWeight::Medium);
    let right_edge = ix + iw;
    c.draw_text(
        &ram_primary,
        right_edge - sec_w - pri_w,
        r.y + 12.0,
        11.5,
        FontWeight::Medium,
        pal.text,
    );
    c.draw_text(
        &ram_secondary,
        right_edge - sec_w,
        r.y + 12.0,
        11.5,
        FontWeight::Regular,
        pal.muted,
    );

    let fps_w = c.measure_text(&fps_meta, 10.0, FontWeight::Regular);
    c.draw_text(
        &fps_meta,
        right_edge - fps_w,
        r.y + 27.5,
        10.0,
        FontWeight::Regular,
        pal.muted,
    );

    // 32-segment GOP Ring Timeline Visualizer (regular I-frame keyframes + red write-head)
    let strip = Rect::new(ix, r.y + 52.0, iw, 20.0);
    c.fill_round_rect(strip, RADIUS_SM, pal.bg);
    c.stroke_round_rect(strip, RADIUS_SM, 1.0, pal.line);

    const SEGMENTS: usize = 32;
    let inner_x = strip.x + 5.0;
    let inner_w = (strip.w - 10.0).max(32.0);
    let bar_gap = 3.0;
    let bar_w = ((inner_w - bar_gap * (SEGMENTS as f32 - 1.0)) / SEGMENTS as f32).max(2.0);
    let max_bar_h = strip.h - 8.0;
    let p_frame_h = (max_bar_h * 0.56).round();
    let baseline_y = strip.y + strip.h - 4.0;

    let fill_head = if frac > 0.005 {
        Some(((frac * (SEGMENTS - 1) as f32).round() as usize).min(SEGMENTS - 1))
    } else {
        None
    };

    for i in 0..SEGMENTS {
        let bx = inner_x + i as f32 * (bar_w + bar_gap);
        let is_keyframe = i % 4 == 0;

        let (bh, col) = match state.mode {
            RecorderMode::Armed | RecorderMode::Flushing => match fill_head {
                Some(head) if i == head => (max_bar_h, pal.red),
                Some(head) if i < head => {
                    let alpha = if is_keyframe { 245 } else { 155 };
                    (
                        if is_keyframe { max_bar_h } else { p_frame_h },
                        pal.text.with_alpha(alpha),
                    )
                }
                _ => (
                    if is_keyframe { max_bar_h } else { p_frame_h },
                    pal.surface_2,
                ),
            },
            RecorderMode::Recording => {
                if i >= SEGMENTS - 4 {
                    (max_bar_h, pal.red)
                } else {
                    let alpha = if is_keyframe { 245 } else { 145 };
                    (
                        if is_keyframe { max_bar_h } else { p_frame_h },
                        pal.red.with_alpha(alpha),
                    )
                }
            }
            RecorderMode::Idle => (
                if is_keyframe { max_bar_h } else { p_frame_h },
                pal.surface_2,
            ),
        };

        c.fill_round_rect(Rect::new(bx, baseline_y - bh, bar_w, bh), 1.5, col);
    }

    // Bottom Hardware Footer Strip
    let footer_h = 30.0;
    let footer = Rect::new(r.x, r.y + r.h - footer_h, r.w, footer_h);
    c.fill_bottom_round_rect(footer, RADIUS_CARD, pal.surface);
    c.fill_rect(Rect::new(r.x, footer.y, r.w, 1.0), pal.line);

    let vendor_lbl = state.stats.active_vendor.short_label();
    let vw = c.measure_text(vendor_lbl, 9.5, FontWeight::SemiBold) + 12.0;
    let v_rect = Rect::new(ix, footer.y + 6.0, vw, 18.0);
    c.fill_round_rect(v_rect, 4.0, pal.panel);
    c.stroke_round_rect(v_rect, 4.0, 1.0, pal.line_strong);
    c.draw_text_centered(vendor_lbl, v_rect, 9.5, FontWeight::SemiBold, pal.text);

    let zc_label = if state.stats.zero_copy {
        "ZERO-COPY"
    } else {
        "CROSS-GPU"
    };
    let zc_w = c.measure_text(zc_label, 9.5, FontWeight::SemiBold);
    c.draw_text(
        zc_label,
        right_edge - zc_w,
        footer.y + 10.0,
        9.5,
        FontWeight::SemiBold,
        if state.stats.zero_copy {
            pal.muted
        } else {
            pal.amber
        },
    );

    let enc_x = v_rect.x + v_rect.w + 8.0;
    let enc_max_w = (right_edge - zc_w - enc_x - 10.0).max(40.0);
    let enc_text = c.fit_text_ellipsis(
        &state.stats.active_encoder_label,
        enc_max_w,
        11.0,
        FontWeight::Regular,
    );
    c.draw_text(
        &enc_text,
        enc_x,
        footer.y + 9.0,
        11.0,
        FontWeight::Regular,
        pal.muted,
    );

    // Outer hairline border drawn last so footer seam is seamless
    c.stroke_round_rect(r, RADIUS_CARD, 1.0, pal.line);
}

fn draw_transport(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    state: &AppState,
    pal: &Palette,
    r: Rect,
    hover: Option<(f32, f32)>,
) {
    let gap = 8.0;
    let avail = (r.w - gap * 2.0).max(200.0);
    let w_save = (avail * 0.415).round();
    let w_replay = (avail * 0.340).round();
    let w_rec = (avail - w_save - w_replay).max(70.0);

    let save_rect = Rect::new(r.x, r.y, w_save, r.h);
    let replay_rect = Rect::new(save_rect.x + w_save + gap, r.y, w_replay, r.h);
    let rec_rect = Rect::new(replay_rect.x + w_replay + gap, r.y, w_rec, r.h);

    let replay_on = state.mode == RecorderMode::Armed;
    let recording = state.mode == RecorderMode::Recording;

    // 1. Save Clip (`Alt+F10`) — primary solid CTA when Replay is running
    {
        let enabled = replay_on;
        let hovered = enabled && hover.is_some_and(|(hx, hy)| save_rect.contains(hx, hy));
        let bg = if enabled {
            if hovered {
                pal.lit.with_alpha(232)
            } else {
                pal.lit
            }
        } else {
            pal.surface
        };
        let fg = if enabled { pal.on_lit } else { pal.faint };
        c.fill_round_rect(save_rect, RADIUS_BTN, bg);
        if !enabled {
            c.stroke_round_rect(save_rect, RADIUS_BTN, 1.0, pal.line);
        }

        let label = "Save Clip";
        let icon_w = 13.0;
        let lbl_w = c.measure_text(label, 12.0, FontWeight::SemiBold);
        let cy = save_rect.y + save_rect.h * 0.5;

        if let Some(binding) = state.config.hotkeys.save_replay {
            let raw_cap = binding.format_label();
            let max_cap_text = (save_rect.w - icon_w - lbl_w - 38.0).max(24.0);
            let keycap = c.fit_text_ellipsis(&raw_cap, max_cap_text, 9.0, FontWeight::Medium);
            let key_tw = c.measure_text(&keycap, 9.0, FontWeight::Medium);
            let key_w = key_tw + 10.0;
            let total_w = icon_w + 6.0 + lbl_w + 7.0 + key_w;
            let sx = save_rect.x + (save_rect.w - total_w) * 0.5;

            draw_rewind_icon(c, sx + 6.0, cy, fg);
            c.draw_text(
                label,
                sx + icon_w + 6.0,
                save_rect.y + (save_rect.h - 13.5) * 0.5,
                12.0,
                FontWeight::SemiBold,
                fg,
            );

            let cap_rect = Rect::new(sx + icon_w + 6.0 + lbl_w + 7.0, cy - 8.5, key_w, 17.0);
            let cap_bg = if enabled {
                Color::rgba(128, 128, 128, 56)
            } else {
                pal.panel
            };
            c.fill_round_rect(cap_rect, 4.0, cap_bg);
            c.draw_text_centered(
                &keycap,
                cap_rect,
                9.0,
                FontWeight::Medium,
                if enabled {
                    fg.with_alpha(205)
                } else {
                    pal.faint
                },
            );
        } else {
            let total_w = icon_w + 6.0 + lbl_w;
            let sx = save_rect.x + (save_rect.w - total_w) * 0.5;
            draw_rewind_icon(c, sx + 6.0, cy, fg);
            c.draw_text(
                label,
                sx + icon_w + 6.0,
                save_rect.y + (save_rect.h - 13.5) * 0.5,
                12.0,
                FontWeight::SemiBold,
                fg,
            );
        }

        if enabled {
            layout.hits.push(HitZone {
                rect: save_rect,
                action: UiAction::SaveReplay,
            });
        }
    }

    // 2. Start Replay / Stop Replay (`Space` / `Alt+F8`)
    {
        let enabled = !recording;
        let solid_lit = state.mode == RecorderMode::Idle;
        let hovered = enabled && hover.is_some_and(|(hx, hy)| replay_rect.contains(hx, hy));

        let bg = if solid_lit {
            if hovered {
                pal.lit.with_alpha(232)
            } else {
                pal.lit
            }
        } else if replay_on {
            if hovered { pal.surface_2 } else { pal.panel }
        } else {
            pal.surface
        };
        let fg = if solid_lit {
            pal.on_lit
        } else if enabled {
            pal.text
        } else {
            pal.faint
        };

        c.fill_round_rect(replay_rect, RADIUS_BTN, bg);
        if !solid_lit {
            c.stroke_round_rect(
                replay_rect,
                RADIUS_BTN,
                1.0,
                if replay_on { pal.line_strong } else { pal.line },
            );
        }

        let label = if solid_lit {
            "Start Replay"
        } else {
            "Stop Replay"
        };
        if solid_lit {
            c.draw_text_centered(label, replay_rect, 12.0, FontWeight::SemiBold, fg);
        } else {
            let tw = c.measure_text(label, 12.0, FontWeight::SemiBold);
            let total_w = 10.0 + 6.0 + tw;
            let sx = replay_rect.x + (replay_rect.w - total_w) * 0.5;
            let cy = replay_rect.y + replay_rect.h * 0.5;
            draw_tally_dot(
                c,
                sx + 4.5,
                cy,
                if replay_on {
                    RecorderMode::Armed
                } else {
                    RecorderMode::Idle
                },
                pal,
            );
            c.draw_text(
                label,
                sx + 16.0,
                replay_rect.y + (replay_rect.h - 13.5) * 0.5,
                12.0,
                FontWeight::SemiBold,
                fg,
            );
        }

        if enabled {
            layout.hits.push(HitZone {
                rect: replay_rect,
                action: UiAction::ToggleArm,
            });
        }
    }

    // 3. Record / Stop Rec (`R` / `Alt+F9`)
    {
        let hovered = hover.is_some_and(|(hx, hy)| rec_rect.contains(hx, hy));
        let bg = if recording {
            if hovered {
                pal.red.with_alpha(232)
            } else {
                pal.red
            }
        } else if hovered {
            pal.surface_2
        } else {
            pal.surface
        };
        let fg = if recording {
            Color::rgb(255, 255, 255)
        } else {
            pal.text
        };

        c.fill_round_rect(rec_rect, RADIUS_BTN, bg);
        if !recording {
            c.stroke_round_rect(
                rec_rect,
                RADIUS_BTN,
                1.0,
                if hovered { pal.line_strong } else { pal.line },
            );
        }

        let label = if recording { "Stop Rec" } else { "Record" };
        let tw = c.measure_text(label, 12.0, FontWeight::SemiBold);
        let total_w = 10.0 + 6.0 + tw;
        let sx = rec_rect.x + (rec_rect.w - total_w) * 0.5;
        let cy = rec_rect.y + rec_rect.h * 0.5;

        if recording {
            c.fill_round_rect(Rect::new(sx + 1.0, cy - 4.0, 8.0, 8.0), 2.0, fg);
        } else {
            // Neutral stroked circle while idle/replay so #E8262D stays singular
            c.stroke_circle(sx + 4.5, cy, 4.0, 1.5, fg);
        }
        c.draw_text(
            label,
            sx + 16.0,
            rec_rect.y + (rec_rect.h - 13.5) * 0.5,
            12.0,
            FontWeight::SemiBold,
            fg,
        );

        layout.hits.push(HitZone {
            rect: rec_rect,
            action: UiAction::ToggleRecord,
        });
    }
}

fn draw_rewind_icon(c: &mut Canvas<'_>, cx: f32, cy: f32, color: Color) {
    // Crisp 270-degree circular arrow (instant replay mark)
    c.stroke_arc(cx, cy, 5.0, -2.2, 2.95, 1.5, color);
    c.stroke_polyline(
        &[
            (cx - 5.8, cy - 4.6),
            (cx - 5.2, cy - 1.5),
            (cx - 2.1, cy - 2.0),
        ],
        1.5,
        color,
    );
}

fn draw_clips_section(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    state: &AppState,
    pal: &Palette,
    r: Rect,
    hover: Option<(f32, f32)>,
) {
    // Section header: RECENT CLIPS + clickable output folder link
    c.draw_text(
        "RECENT CLIPS",
        r.x,
        r.y + 2.0,
        10.0,
        FontWeight::SemiBold,
        pal.muted,
    );

    let dir_raw = state.config.output_dir.to_string_lossy();
    let dir_str = c.fit_text_ellipsis(&dir_raw, r.w * 0.52, 10.5, FontWeight::Regular);
    let dw = c.measure_text(&dir_str, 10.5, FontWeight::Regular);
    let path_rect = Rect::new(r.x + r.w - dw - 14.0, r.y - 2.0, dw + 14.0, 18.0);
    let path_hover = hover.is_some_and(|(hx, hy)| path_rect.contains(hx, hy));
    let path_col = if path_hover { pal.text } else { pal.faint };
    c.draw_text(
        &dir_str,
        path_rect.x,
        r.y + 1.5,
        10.5,
        FontWeight::Regular,
        path_col,
    );
    // Tiny top-right external arrow (`↗`)
    let ax = path_rect.x + dw + 5.0;
    let ay = r.y + 4.0;
    c.stroke_line(ax, ay + 6.0, ax + 6.0, ay, 1.25, path_col);
    c.stroke_polyline(
        &[(ax + 1.5, ay), (ax + 6.0, ay), (ax + 6.0, ay + 4.5)],
        1.25,
        path_col,
    );
    layout.hits.push(HitZone {
        rect: path_rect,
        action: UiAction::OpenClipsFolder,
    });

    let list_y = r.y + 22.0;
    c.fill_rect(Rect::new(r.x, list_y, r.w, 1.0), pal.line);

    if state.recent_clips.is_empty() {
        let empty = Rect::new(r.x, list_y + 10.0, r.w, 64.0);
        c.fill_round_rect(empty, RADIUS_BTN, pal.panel);
        c.stroke_round_rect(empty, RADIUS_BTN, 1.0, pal.line);
        let empty_msg = match state.config.hotkeys.save_replay {
            Some(b) => format!("No clips saved yet — press {b} while replay is running"),
            None => "No clips saved yet — click Save Clip while replay is running".into(),
        };
        c.draw_text_centered(&empty_msg, empty, 11.5, FontWeight::Regular, pal.muted);
        return;
    }

    let row_h = 46.0;
    let avail_h = (r.y + r.h - list_y - 2.0).max(row_h);
    let max_rows = (avail_h / row_h).floor().max(1.0) as usize;
    let mut cy = list_y + 1.0;

    for (idx, clip) in state.recent_clips.iter().take(max_rows).enumerate() {
        let row = Rect::new(r.x, cy, r.w, row_h);
        let del_rect = Rect::new(
            row.x + row.w - 28.0,
            row.y + (row_h - 24.0) * 0.5,
            24.0,
            24.0,
        );
        let del_hover = hover.is_some_and(|(hx, hy)| del_rect.contains(hx, hy));
        let row_hover = !del_hover && hover.is_some_and(|(hx, hy)| row.contains(hx, hy));

        if row_hover {
            c.fill_round_rect(
                Rect::new(row.x, row.y + 2.0, row.w, row.h - 4.0),
                6.0,
                pal.panel,
            );
        }

        // Bottom hairline divider
        c.fill_rect(Rect::new(row.x, row.y + row.h - 1.0, row.w, 1.0), pal.line);

        // Play Icon Tile
        let play_rect = Rect::new(row.x + 6.0, row.y + (row_h - 27.0) * 0.5, 27.0, 27.0);
        c.fill_round_rect(
            play_rect,
            RADIUS_SM,
            if row_hover { pal.lit } else { pal.surface },
        );
        if !row_hover {
            c.stroke_round_rect(play_rect, RADIUS_SM, 1.0, pal.line);
        }
        let pcx = play_rect.x + play_rect.w * 0.5;
        let pcy = play_rect.y + play_rect.h * 0.5;
        c.fill_triangle(
            (pcx - 2.8, pcy - 4.4),
            (pcx + 4.4, pcy),
            (pcx - 2.8, pcy + 4.4),
            if row_hover { pal.on_lit } else { pal.muted },
        );

        // Clip Name (with muted .mp4 suffix) + Metadata sub-line
        let text_x = play_rect.x + play_rect.w + 10.0;
        let text_max_w = (del_rect.x - text_x - 10.0).max(60.0);

        if let Some(stem) = clip.file_name.strip_suffix(".mp4") {
            let ext = ".mp4";
            let ext_w = c.measure_text(ext, 12.0, FontWeight::Regular);
            let stem_fit = c.fit_text_ellipsis(
                stem,
                (text_max_w - ext_w).max(20.0),
                12.0,
                FontWeight::Medium,
            );
            let stem_w = c.measure_text(&stem_fit, 12.0, FontWeight::Medium);
            c.draw_text(
                &stem_fit,
                text_x,
                row.y + 8.5,
                12.0,
                FontWeight::Medium,
                pal.text,
            );
            c.draw_text(
                ext,
                text_x + stem_w,
                row.y + 8.5,
                12.0,
                FontWeight::Regular,
                pal.faint,
            );
        } else {
            let fitted = c.fit_text_ellipsis(&clip.file_name, text_max_w, 12.0, FontWeight::Medium);
            c.draw_text(
                &fitted,
                text_x,
                row.y + 8.5,
                12.0,
                FontWeight::Medium,
                pal.text,
            );
        }

        let meta = format!(
            "{} · {} · {}",
            format_duration_sec(clip.duration_secs),
            format_bytes(clip.size_bytes),
            clip.timestamp_label
        );
        let meta_fit = c.fit_text_ellipsis(&meta, text_max_w, 10.5, FontWeight::Regular);
        c.draw_text(
            &meta_fit,
            text_x,
            row.y + 25.5,
            10.5,
            FontWeight::Regular,
            pal.muted,
        );

        // Delete (`×`) button
        if del_hover {
            c.fill_round_rect(del_rect, 6.0, pal.red);
        }
        let dcx = del_rect.x + del_rect.w * 0.5;
        let dcy = del_rect.y + del_rect.h * 0.5;
        let x_col = if del_hover {
            Color::rgb(255, 255, 255)
        } else {
            pal.faint
        };
        c.stroke_line(dcx - 3.6, dcy - 3.6, dcx + 3.6, dcy + 3.6, 1.4, x_col);
        c.stroke_line(dcx + 3.6, dcy - 3.6, dcx - 3.6, dcy + 3.6, 1.4, x_col);

        // Push row hit first, delete hit second (top-most wins in reverse scan).
        layout.hits.push(HitZone {
            rect: row,
            action: UiAction::OpenClip(idx),
        });
        layout.hits.push(HitZone {
            rect: del_rect,
            action: UiAction::DeleteClip(idx),
        });

        cy += row_h;
    }
}

fn draw_right_rail(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    state: &AppState,
    pal: &Palette,
    r: Rect,
    hover: Option<(f32, f32)>,
) {
    let pad = 14.0;
    let rx = r.x + pad;
    let rw = (r.w - pad * 2.0).max(200.0);
    let mut y = r.y + 11.0;

    // ── SECTION 1: CAPTURE ──
    c.draw_text("CAPTURE", rx, y, 10.0, FontWeight::SemiBold, pal.muted);
    y += 17.0;

    // GPU Adapter
    c.draw_text("GPU Adapter", rx, y, 11.0, FontWeight::Medium, pal.muted);
    y += 15.0;
    let gpu_rect = Rect::new(rx, y, rw, 28.0);
    draw_cycle_selector(
        c,
        layout,
        gpu_rect,
        &state.gpu_selection_label(),
        UiAction::CycleGpu,
        pal,
        hover,
    );
    y += 35.0;

    // Codec
    c.draw_text("Codec", rx, y, 11.0, FontWeight::Medium, pal.muted);
    y += 15.0;
    let codecs: Vec<(&str, bool, Option<UiAction>)> = VideoCodec::ALL
        .iter()
        .map(|&codec| {
            (
                codec.label(),
                state.config.codec == codec,
                Some(UiAction::SetCodec(codec)),
            )
        })
        .collect();
    draw_quiet_segmented(c, layout, Rect::new(rx, y, rw, 28.0), &codecs, pal, hover);
    y += 35.0;

    // Resolution & FPS
    c.draw_text(
        "Resolution & FPS",
        rx,
        y,
        11.0,
        FontWeight::Medium,
        pal.muted,
    );
    y += 15.0;
    let dual_gap = 6.0;
    let res_w = ((rw - dual_gap) * 0.67).round();
    let fps_w = rw - dual_gap - res_w;
    let res_opts: Vec<(&str, bool, Option<UiAction>)> = ResolutionPreset::ALL
        .iter()
        .map(|&rp| {
            (
                rp.label(),
                state.config.resolution == rp,
                Some(UiAction::SetResolution(rp)),
            )
        })
        .collect();
    draw_quiet_segmented(
        c,
        layout,
        Rect::new(rx, y, res_w, 28.0),
        &res_opts,
        pal,
        hover,
    );
    let fps_opts = [
        ("30", state.config.fps == 30, Some(UiAction::SetFps(30))),
        ("60", state.config.fps == 60, Some(UiAction::SetFps(60))),
    ];
    draw_quiet_segmented(
        c,
        layout,
        Rect::new(rx + res_w + dual_gap, y, fps_w, 28.0),
        &fps_opts,
        pal,
        hover,
    );
    y += 35.0;

    // Bitrate
    c.draw_text("Bitrate", rx, y, 11.0, FontWeight::Medium, pal.muted);
    let mbps_w = c.measure_text("Mbps", 10.0, FontWeight::Regular);
    c.draw_text(
        "Mbps",
        rx + rw - mbps_w,
        y + 1.0,
        10.0,
        FontWeight::Regular,
        pal.faint,
    );
    y += 15.0;
    let bitrates = [
        (
            "6",
            state.config.bitrate_kbps == 6_000,
            Some(UiAction::SetBitrateKbps(6_000)),
        ),
        (
            "12",
            state.config.bitrate_kbps == 12_000,
            Some(UiAction::SetBitrateKbps(12_000)),
        ),
        (
            "20",
            state.config.bitrate_kbps == 20_000,
            Some(UiAction::SetBitrateKbps(20_000)),
        ),
        (
            "35",
            state.config.bitrate_kbps == 35_000,
            Some(UiAction::SetBitrateKbps(35_000)),
        ),
    ];
    draw_quiet_segmented(c, layout, Rect::new(rx, y, rw, 28.0), &bitrates, pal, hover);
    y += 35.0;

    // Replay Window + Live Ring RAM Estimate
    c.draw_text("Replay Window", rx, y, 11.0, FontWeight::Medium, pal.muted);
    let budget_lbl = format!(
        "~{} RAM",
        format_bytes(state.config.ring_budget_bytes() as u64)
    );
    let bw = c.measure_text(&budget_lbl, 10.0, FontWeight::Regular);
    c.draw_text(
        &budget_lbl,
        rx + rw - bw,
        y + 1.0,
        10.0,
        FontWeight::Regular,
        pal.faint,
    );
    y += 15.0;
    let windows: Vec<(&str, bool, Option<UiAction>)> = RheaConfig::REPLAY_CHOICES
        .iter()
        .map(|&s| {
            let lbl = match s {
                15 => "15s",
                30 => "30s",
                60 => "60s",
                _ => "120s",
            };
            (
                lbl,
                state.config.replay_seconds == s,
                Some(UiAction::SetReplaySeconds(s)),
            )
        })
        .collect();
    draw_quiet_segmented(c, layout, Rect::new(rx, y, rw, 28.0), &windows, pal, hover);
    y += 37.0;

    // Section Divider
    c.fill_rect(Rect::new(r.x, y, r.w, 1.0), pal.line);
    y += 11.0;

    // ── SECTION 2: AUDIO (Unified Channel Strips + Track Routing) ──
    c.draw_text("AUDIO", rx, y, 10.0, FontWeight::SemiBold, pal.muted);
    let aac_w = c.measure_text("48 kHz AAC", 10.0, FontWeight::Regular);
    c.draw_text(
        "48 kHz AAC",
        rx + rw - aac_w,
        y,
        10.0,
        FontWeight::Regular,
        pal.faint,
    );
    y += 17.0;

    // Unified Desktop Audio Channel (Toggle + Recording Volume Slider + Device)
    let ch_h = 77.0;
    draw_audio_channel(
        c,
        layout,
        Rect::new(rx, y, rw, ch_h),
        AudioIcon::Speaker,
        "Desktop",
        if state.config.desktop_audio_enabled {
            "ON"
        } else {
            "OFF"
        },
        state.config.desktop_audio_enabled,
        state.config.desktop_volume_pct,
        SliderKind::DesktopVolume,
        &state.desktop_audio_device_label(),
        UiAction::ToggleDesktopAudio,
        UiAction::CycleDesktopAudioDevice,
        pal,
        hover,
    );
    y += ch_h + 8.0;

    // Unified Microphone Channel (Toggle + Recording Volume Slider + Device)
    draw_audio_channel(
        c,
        layout,
        Rect::new(rx, y, rw, ch_h),
        AudioIcon::Mic,
        "Microphone",
        if state.config.mic_enabled {
            "ON"
        } else {
            "MUTED"
        },
        state.config.mic_enabled,
        state.config.mic_volume_pct,
        SliderKind::MicVolume,
        &state.mic_device_label(),
        UiAction::ToggleMicAudio,
        UiAction::CycleMicDevice,
        pal,
        hover,
    );
    y += ch_h + 8.0;

    // Track Routing (clicking the active segment is a safe no-op)
    let is_dual = state.config.audio_mix_mode == AudioMixMode::DualTrack;
    let track_opts = [
        (
            "1 Track · Mix",
            !is_dual,
            if is_dual {
                Some(UiAction::ToggleAudioMixMode)
            } else {
                None
            },
        ),
        (
            "2 Tracks · MP4",
            is_dual,
            if !is_dual {
                Some(UiAction::ToggleAudioMixMode)
            } else {
                None
            },
        ),
    ];
    draw_quiet_segmented(
        c,
        layout,
        Rect::new(rx, y, rw, 28.0),
        &track_opts,
        pal,
        hover,
    );
}

fn draw_cycle_selector(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    rect: Rect,
    value: &str,
    action: UiAction,
    pal: &Palette,
    hover: Option<(f32, f32)>,
) {
    let hovered = hover.is_some_and(|(hx, hy)| rect.contains(hx, hy));
    c.fill_round_rect(
        rect,
        RADIUS_CTRL,
        if hovered { pal.surface_2 } else { pal.surface },
    );
    c.stroke_round_rect(
        rect,
        RADIUS_CTRL,
        1.0,
        if hovered { pal.line_strong } else { pal.line },
    );

    let fitted = c.fit_text_ellipsis(value, (rect.w - 32.0).max(20.0), 11.5, FontWeight::Medium);
    c.draw_text(
        &fitted,
        rect.x + 9.0,
        rect.y + 7.5,
        11.5,
        FontWeight::Medium,
        pal.text,
    );

    draw_chevrons_up_down(c, rect.x + rect.w - 13.0, rect.y + rect.h * 0.5, pal.faint);
    layout.hits.push(HitZone { rect, action });
}

fn draw_chevrons_up_down(c: &mut Canvas<'_>, cx: f32, cy: f32, color: Color) {
    c.stroke_polyline(
        &[(cx - 2.6, cy - 1.6), (cx, cy - 4.2), (cx + 2.6, cy - 1.6)],
        1.3,
        color,
    );
    c.stroke_polyline(
        &[(cx - 2.6, cy + 1.6), (cx, cy + 4.2), (cx + 2.6, cy + 1.6)],
        1.3,
        color,
    );
}

fn draw_quiet_segmented(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    container: Rect,
    items: &[(&str, bool, Option<UiAction>)],
    pal: &Palette,
    hover: Option<(f32, f32)>,
) {
    c.fill_round_rect(container, RADIUS_CTRL, pal.bg);
    c.stroke_round_rect(container, RADIUS_CTRL, 1.0, pal.line);
    if items.is_empty() {
        return;
    }
    let pad = 2.0;
    let gap = 2.0;
    let count = items.len() as f32;
    let inner_w = (container.w - pad * 2.0 - gap * (count - 1.0)).max(1.0);
    let item_w = inner_w / count;

    for (i, (label, selected, action)) in items.iter().enumerate() {
        let ir = Rect::new(
            container.x + pad + i as f32 * (item_w + gap),
            container.y + pad,
            item_w,
            container.h - pad * 2.0,
        );
        let hovered = hover.is_some_and(|(hx, hy)| ir.contains(hx, hy));

        if *selected {
            c.fill_round_rect(ir, 6.0, pal.surface_2);
            c.stroke_round_rect(ir, 6.0, 1.0, pal.line_strong);
        } else if hovered {
            c.fill_round_rect(ir, 6.0, pal.surface);
        }

        let fg = if *selected || hovered {
            pal.text
        } else {
            pal.muted
        };
        c.draw_text_centered(
            label,
            ir,
            11.0,
            if *selected {
                FontWeight::SemiBold
            } else {
                FontWeight::Medium
            },
            fg,
        );

        if let Some(act) = action {
            layout.hits.push(HitZone {
                rect: ir,
                action: act.clone(),
            });
        }
    }
}

#[derive(Clone, Copy)]
enum AudioIcon {
    Speaker,
    Mic,
}

#[allow(clippy::too_many_arguments)]
fn draw_audio_channel(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    rect: Rect,
    icon: AudioIcon,
    title: &str,
    status_lbl: &str,
    enabled: bool,
    volume_pct: u8,
    slider_kind: SliderKind,
    device_label: &str,
    toggle_action: UiAction,
    cycle_action: UiAction,
    pal: &Palette,
    hover: Option<(f32, f32)>,
) {
    let radius = 9.0;
    let top_h = 27.0;
    let vol_h = 25.0;
    let top_rect = Rect::new(rect.x, rect.y, rect.w, top_h);
    let vol_rect = Rect::new(rect.x, rect.y + top_h, rect.w, vol_h);
    let bot_rect = Rect::new(
        rect.x,
        rect.y + top_h + vol_h,
        rect.w,
        rect.h - top_h - vol_h,
    );

    let top_hover = hover.is_some_and(|(hx, hy)| top_rect.contains(hx, hy));
    let vol_hover = hover.is_some_and(|(hx, hy)| vol_rect.contains(hx, hy));
    let bot_hover = hover.is_some_and(|(hx, hy)| bot_rect.contains(hx, hy));

    c.fill_round_rect(rect, radius, pal.bg);
    if top_hover {
        c.fill_top_round_rect(top_rect, radius, pal.surface);
    }
    if vol_hover {
        c.fill_rect(vol_rect, pal.surface);
    }
    if bot_hover {
        c.fill_bottom_round_rect(bot_rect, radius, pal.surface);
    }
    c.fill_rect(Rect::new(rect.x, rect.y + top_h, rect.w, 1.0), pal.line);
    c.fill_rect(
        Rect::new(rect.x, rect.y + top_h + vol_h, rect.w, 1.0),
        pal.line,
    );

    let fg_main = if enabled { pal.text } else { pal.muted };
    let icon_col = if enabled { pal.text } else { pal.faint };
    let ix = top_rect.x + 15.0;
    let iy = top_rect.y + top_h * 0.5;

    match icon {
        AudioIcon::Speaker => {
            c.stroke_polyline(
                &[
                    (ix - 4.5, iy - 2.0),
                    (ix - 2.0, iy - 2.0),
                    (ix + 0.8, iy - 4.4),
                    (ix + 0.8, iy + 4.4),
                    (ix - 2.0, iy + 2.0),
                    (ix - 4.5, iy + 2.0),
                    (ix - 4.5, iy - 2.0),
                ],
                1.3,
                icon_col,
            );
            if enabled {
                c.stroke_arc(ix + 1.2, iy, 3.2, -0.85, 0.85, 1.25, icon_col);
                c.stroke_arc(ix + 1.2, iy, 5.4, -0.85, 0.85, 1.2, icon_col);
            } else {
                c.stroke_line(ix + 2.6, iy - 2.2, ix + 6.2, iy + 2.2, 1.3, pal.faint);
                c.stroke_line(ix + 6.2, iy - 2.2, ix + 2.6, iy + 2.2, 1.3, pal.faint);
            }
        }
        AudioIcon::Mic => {
            c.stroke_round_rect(Rect::new(ix - 2.2, iy - 5.2, 4.4, 7.2), 2.2, 1.3, icon_col);
            c.stroke_arc(
                ix,
                iy - 0.8,
                4.4,
                0.15,
                std::f32::consts::PI - 0.15,
                1.3,
                icon_col,
            );
            c.stroke_line(ix, iy + 3.6, ix, iy + 5.6, 1.3, icon_col);
            if !enabled {
                c.stroke_line(ix - 4.5, iy - 4.5, ix + 4.5, iy + 4.5, 1.35, pal.faint);
            }
        }
    }

    c.draw_text(
        title,
        top_rect.x + 26.0,
        top_rect.y + 7.0,
        11.5,
        FontWeight::SemiBold,
        fg_main,
    );

    // Hardware pill toggle switch + ON/OFF/MUTED readout
    let sw_w = 26.0;
    let sw_h = 15.0;
    let sw_rect = Rect::new(
        top_rect.x + top_rect.w - sw_w - 9.0,
        top_rect.y + (top_h - sw_h) * 0.5,
        sw_w,
        sw_h,
    );
    let lbl_w = c.measure_text(status_lbl, 9.5, FontWeight::Medium);
    c.draw_text(
        status_lbl,
        sw_rect.x - lbl_w - 7.0,
        top_rect.y + 8.5,
        9.5,
        FontWeight::Medium,
        pal.muted,
    );

    draw_switch(c, sw_rect, enabled, pal);

    // Middle recording volume slider row (software gain 0..=200%, unity tick at 100%)
    let clamped_pct = volume_pct.min(RheaConfig::MAX_AUDIO_VOLUME_PCT);
    let boosted = clamped_pct > 100;
    let vol_lbl_col = if vol_hover {
        pal.text
    } else if enabled {
        pal.muted
    } else {
        pal.faint
    };
    c.draw_text(
        "Vol",
        vol_rect.x + 9.0,
        vol_rect.y + 7.5,
        9.5,
        FontWeight::Medium,
        vol_lbl_col,
    );

    let track_x = vol_rect.x + 34.0;
    let track_w = (vol_rect.w - 84.0).max(60.0);
    let track_cy = vol_rect.y + vol_rect.h * 0.5;
    let track_h = 4.0;
    let unity_x = track_x + track_w * 0.5;
    let frac = clamped_pct as f32 / RheaConfig::MAX_AUDIO_VOLUME_PCT as f32;
    let thumb_x = track_x + track_w * frac;

    c.fill_round_rect(
        Rect::new(track_x, track_cy - track_h * 0.5, track_w, track_h),
        track_h * 0.5,
        pal.surface_2,
    );
    // Subtle 100% unity-gain center notch
    c.fill_rect(
        Rect::new(unity_x - 0.5, track_cy - 4.5, 1.0, 9.0),
        pal.line_strong,
    );

    let base_fill_w = (thumb_x - track_x).min(track_w * 0.5);
    if base_fill_w > 0.5 {
        c.fill_round_rect(
            Rect::new(track_x, track_cy - track_h * 0.5, base_fill_w, track_h),
            track_h * 0.5,
            if enabled { pal.text } else { pal.faint },
        );
    }
    if boosted {
        let boost_w = (thumb_x - unity_x).max(0.0);
        if boost_w > 0.5 {
            c.fill_round_rect(
                Rect::new(unity_x, track_cy - track_h * 0.5, boost_w, track_h),
                track_h * 0.5,
                if enabled { pal.amber } else { pal.faint },
            );
        }
    }

    let thumb_r = if vol_hover { 5.2 } else { 4.5 };
    let thumb_ring = if vol_hover { pal.surface } else { pal.bg };
    let thumb_col = if !enabled {
        pal.muted
    } else if boosted {
        pal.amber
    } else {
        pal.text
    };
    c.fill_circle(thumb_x, track_cy, thumb_r + 1.5, thumb_ring);
    c.fill_circle(thumb_x, track_cy, thumb_r, thumb_col);

    let pct_str = format!("{clamped_pct}%");
    let pct_w = c.measure_text(&pct_str, 10.0, FontWeight::Medium);
    let pct_col = if !enabled {
        pal.faint
    } else if boosted {
        pal.amber
    } else {
        pal.text
    };
    c.draw_text(
        &pct_str,
        vol_rect.x + vol_rect.w - pct_w - 9.0,
        vol_rect.y + 7.2,
        10.0,
        FontWeight::Medium,
        pct_col,
    );

    layout.sliders.push(SliderZone {
        rect: vol_rect,
        track_x,
        track_w,
        kind: slider_kind,
    });

    // Bottom device selector row
    let dev_color = if bot_hover {
        pal.text
    } else if enabled {
        pal.muted
    } else {
        pal.faint
    };
    let fitted = c.fit_text_ellipsis(
        device_label,
        (bot_rect.w - 30.0).max(20.0),
        10.5,
        FontWeight::Regular,
    );
    c.draw_text(
        &fitted,
        bot_rect.x + 9.0,
        bot_rect.y + 6.5,
        10.5,
        FontWeight::Regular,
        dev_color,
    );
    draw_chevrons_up_down(
        c,
        bot_rect.x + bot_rect.w - 13.0,
        bot_rect.y + bot_rect.h * 0.5,
        pal.faint,
    );

    // Outer hairline border drawn last
    c.stroke_round_rect(rect, radius, 1.0, pal.line);

    layout.hits.push(HitZone {
        rect: top_rect,
        action: toggle_action,
    });
    layout.hits.push(HitZone {
        rect: bot_rect,
        action: cycle_action,
    });
}

fn draw_switch(c: &mut Canvas<'_>, rect: Rect, enabled: bool, pal: &Palette) {
    let radius = rect.h * 0.5;
    c.fill_round_rect(rect, radius, pal.surface_2);
    c.stroke_round_rect(rect, radius, 1.0, pal.line_strong);
    let thumb_cx = if enabled {
        rect.x + rect.w - radius
    } else {
        rect.x + radius
    };
    c.fill_circle(
        thumb_cx,
        rect.y + radius,
        4.5,
        if enabled { pal.text } else { pal.muted },
    );
}

fn draw_small_button(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    rect: Rect,
    label: &str,
    action: UiAction,
    pal: &Palette,
    hover: Option<(f32, f32)>,
) {
    let hovered = hover.is_some_and(|(hx, hy)| rect.contains(hx, hy));
    let (bg, border, fg) = if hovered {
        (pal.surface_2, pal.line_strong, pal.text)
    } else {
        (pal.surface, pal.line, pal.muted)
    };
    c.fill_round_rect(rect, RADIUS_SM, bg);
    c.stroke_round_rect(rect, RADIUS_SM, 1.0, border);
    c.draw_text_centered(label, rect, 10.0, FontWeight::Medium, fg);
    layout.hits.push(HitZone { rect, action });
}

fn draw_shortcuts_modal(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    state: &AppState,
    pal: &Palette,
    w: f32,
    h: f32,
    hover: Option<(f32, f32)>,
) {
    layout.sliders.clear();
    c.fill_rect(Rect::new(0.0, 0.0, w, h), pal.scrim);
    // Clicking scrim outside the modal closes shortcuts overlay
    layout.hits.push(HitZone {
        rect: Rect::new(0.0, 0.0, w, h),
        action: UiAction::ToggleShortcuts,
    });

    let mw = (w - 48.0).min(492.0);
    let mh = 456.0;
    let card = Rect::new((w - mw) * 0.5, (h - mh) * 0.5, mw, mh);

    c.fill_round_rect(
        Rect::new(card.x, card.y + 8.0, card.w, card.h),
        RADIUS_PANEL,
        pal.shadow,
    );
    c.fill_round_rect(card, RADIUS_PANEL, pal.panel);
    c.stroke_round_rect(card, RADIUS_PANEL, 1.0, pal.line_strong);

    // Clicking empty space inside the modal cancels active capture without closing the modal
    layout.hits.push(HitZone {
        rect: card,
        action: UiAction::CancelHotkeyCapture,
    });

    // Signature #E8262D left accent bar on modal heading
    c.fill_round_rect(
        Rect::new(card.x + 20.0, card.y + 20.0, 3.0, 18.0),
        1.5,
        pal.red,
    );
    c.draw_text(
        "Shortcuts & Hotkeys",
        card.x + 32.0,
        card.y + 20.5,
        15.0,
        FontWeight::SemiBold,
        pal.text,
    );

    let close_rect = Rect::new(card.x + card.w - 46.0, card.y + 16.0, 26.0, 26.0);
    draw_icon_btn(
        c,
        layout,
        close_rect,
        HeaderIcon::Close,
        UiAction::ToggleShortcuts,
        pal,
        hover,
    );

    // Column labels
    let hdr_y = card.y + 52.0;
    c.draw_text(
        "IN-APP",
        card.x + 20.0,
        hdr_y,
        9.5,
        FontWeight::SemiBold,
        pal.faint,
    );
    c.draw_text(
        "ACTION",
        card.x + 92.0,
        hdr_y,
        9.5,
        FontWeight::SemiBold,
        pal.faint,
    );
    let gh_lbl = "GLOBAL HOTKEY";
    let gh_w = c.measure_text(gh_lbl, 9.5, FontWeight::SemiBold);
    c.draw_text(
        gh_lbl,
        card.x + card.w - 20.0 - gh_w,
        hdr_y,
        9.5,
        FontWeight::SemiBold,
        pal.faint,
    );

    // 1. Rebindable global hotkey rows
    let mut ry = card.y + 72.0;
    for slot in HotkeySlot::ALL {
        let local_key = slot.local_key_label();
        let cap_w = (c.measure_text(local_key, 11.0, FontWeight::SemiBold) + 18.0).max(58.0);
        let cap = Rect::new(card.x + 20.0, ry, cap_w, 25.0);
        c.fill_round_rect(cap, RADIUS_SM, pal.surface);
        c.stroke_round_rect(cap, RADIUS_SM, 1.0, pal.line_strong);
        c.draw_text_centered(local_key, cap, 11.0, FontWeight::SemiBold, pal.text);

        let is_recording = state.recording_hotkey == Some(slot);
        let binding = state.config.hotkeys.get(slot);
        let btn_label = if is_recording {
            "Press keys…".to_string()
        } else {
            state.config.hotkeys.label(slot)
        };
        let btn_w =
            (c.measure_text(&btn_label, 10.5, FontWeight::SemiBold) + 20.0).clamp(88.0, 140.0);
        let btn_rect = Rect::new(card.x + card.w - 20.0 - btn_w, ry, btn_w, 25.0);
        let btn_hover = hover.is_some_and(|(hx, hy)| btn_rect.contains(hx, hy));

        let (btn_bg, btn_border, btn_fg) = if is_recording {
            (pal.red.with_alpha(30), pal.red, pal.red_text)
        } else if binding.is_none() {
            (
                if btn_hover { pal.surface } else { pal.bg },
                if btn_hover { pal.line_strong } else { pal.line },
                if btn_hover { pal.muted } else { pal.faint },
            )
        } else {
            (
                if btn_hover {
                    pal.surface_2
                } else {
                    pal.surface
                },
                if btn_hover { pal.text } else { pal.line_strong },
                pal.text,
            )
        };
        c.fill_round_rect(btn_rect, RADIUS_SM, btn_bg);
        c.stroke_round_rect(
            btn_rect,
            RADIUS_SM,
            if is_recording { 1.5 } else { 1.0 },
            btn_border,
        );
        let fit_btn = c.fit_text_ellipsis(&btn_label, btn_w - 14.0, 10.5, FontWeight::SemiBold);
        c.draw_text_centered(&fit_btn, btn_rect, 10.5, FontWeight::SemiBold, btn_fg);
        layout.hits.push(HitZone {
            rect: btn_rect,
            action: UiAction::StartHotkeyCapture(slot),
        });

        let desc_x = card.x + 92.0;
        let desc_max = (btn_rect.x - desc_x - 10.0).max(60.0);
        let desc_fit = c.fit_text_ellipsis(slot.description(), desc_max, 11.5, FontWeight::Regular);
        c.draw_text(
            &desc_fit,
            desc_x,
            ry + 6.0,
            11.5,
            FontWeight::Regular,
            pal.text,
        );
        ry += 35.0;
    }

    // Divider between rebindable global hotkeys and fixed app shortcuts
    c.fill_rect(
        Rect::new(card.x + 20.0, ry + 1.0, card.w - 40.0, 1.0),
        pal.line,
    );
    ry += 12.0;

    // 2. Fixed in-app shortcuts (`O`, `?`, `Esc`, `Ctrl+Q`)
    for s in SHORTCUTS.iter().skip(4) {
        let cap_w = (c.measure_text(s.key, 11.0, FontWeight::SemiBold) + 18.0).max(58.0);
        let cap = Rect::new(card.x + 20.0, ry, cap_w, 25.0);
        c.fill_round_rect(cap, RADIUS_SM, pal.surface);
        c.stroke_round_rect(cap, RADIUS_SM, 1.0, pal.line_strong);
        c.draw_text_centered(s.key, cap, 11.0, FontWeight::SemiBold, pal.text);

        let gw = c.measure_text(s.global, 10.5, FontWeight::Medium);
        let desc_x = card.x + 92.0;
        let desc_max = (card.x + card.w - 20.0 - gw - desc_x - 10.0).max(60.0);
        let desc_fit = c.fit_text_ellipsis(s.description, desc_max, 11.5, FontWeight::Regular);
        c.draw_text(
            &desc_fit,
            desc_x,
            ry + 6.0,
            11.5,
            FontWeight::Regular,
            pal.text,
        );

        c.draw_text(
            s.global,
            card.x + card.w - 20.0 - gw,
            ry + 6.5,
            10.5,
            FontWeight::Medium,
            pal.muted,
        );
        ry += 34.0;
    }

    // 3. Troubleshooting: detailed logging switch + shareable report
    c.fill_rect(
        Rect::new(card.x + 20.0, ry + 1.0, card.w - 40.0, 1.0),
        pal.line,
    );
    ry += 12.0;
    let debug_on = state.config.debug_mode;
    let sw_rect = Rect::new(card.x + 20.0, ry + 5.0, 26.0, 15.0);
    draw_switch(c, sw_rect, debug_on, pal);
    c.draw_text(
        "Debug mode",
        card.x + 92.0,
        ry + 6.0,
        11.5,
        FontWeight::Regular,
        pal.text,
    );
    let name_w = c.measure_text("Debug mode", 11.5, FontWeight::Regular);
    let report_rect = Rect::new(card.x + card.w - 20.0 - 96.0, ry, 96.0, 25.0);
    let note_x = card.x + 92.0 + name_w + 10.0;
    let note = c.fit_text_ellipsis(
        if debug_on {
            "On · logging every second"
        } else {
            "Off · basic log only"
        },
        report_rect.x - note_x - 10.0,
        10.5,
        FontWeight::Regular,
    );
    c.draw_text(
        &note,
        note_x,
        ry + 6.5,
        10.5,
        FontWeight::Regular,
        pal.muted,
    );
    layout.hits.push(HitZone {
        rect: Rect::new(card.x + 20.0, ry, report_rect.x - card.x - 30.0, 25.0),
        action: UiAction::ToggleDebugMode,
    });
    draw_small_button(
        c,
        layout,
        report_rect,
        "Save report",
        UiAction::SaveDebugReport,
        pal,
        hover,
    );

    // Footer: contextual status/hint + Reset defaults button
    let footer_y = card.y + card.h - 46.0;
    c.fill_rect(
        Rect::new(card.x + 20.0, footer_y, card.w - 40.0, 1.0),
        pal.line,
    );

    let reset_w = 96.0;
    let reset_rect = Rect::new(
        card.x + card.w - 20.0 - reset_w,
        footer_y + 10.5,
        reset_w,
        25.0,
    );
    draw_small_button(
        c,
        layout,
        reset_rect,
        "Reset defaults",
        UiAction::ResetHotkeys,
        pal,
        hover,
    );

    let hint_max_w = (reset_rect.x - (card.x + 20.0) - 10.0).max(80.0);
    let (hint_text, hint_col) = if let Some(err) = &state.hotkey_error {
        (err.as_str(), pal.red_text)
    } else if state.recording_hotkey.is_some() {
        (
            "Press combo · Backspace to clear · Esc to cancel",
            pal.muted,
        )
    } else {
        ("Click any global hotkey pill to rebind", pal.faint)
    };
    let hint_fit = c.fit_text_ellipsis(hint_text, hint_max_w, 10.5, FontWeight::Regular);
    c.draw_text(
        &hint_fit,
        card.x + 20.0,
        footer_y + 17.5,
        10.5,
        FontWeight::Regular,
        hint_col,
    );
}

/// Renders the Rhea UI offscreen at 2× HiDPI and writes a crisp PNG file.
pub fn render_screenshot_png(
    state: &AppState,
    logical_w: u32,
    logical_h: u32,
    scale: f32,
    out_path: &Path,
) -> Result<(), String> {
    let pw = ((logical_w as f32 * scale).round() as u32).max(1);
    let ph = ((logical_h as f32 * scale).round() as u32).max(1);
    let mut pixmap = Pixmap::new(pw, ph).ok_or_else(|| "failed to allocate pixmap".to_string())?;
    let _ = render_ui(&mut pixmap, state, scale, None);

    // Un-premultiply RGBA for standard PNG output.
    let src = pixmap.data();
    let mut rgba = vec![0u8; src.len()];
    for (dst_px, src_px) in rgba
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0.iter())
    {
        let a = src_px[3];
        if a == 0 {
            dst_px.copy_from_slice(&[0, 0, 0, 0]);
        } else if a == 255 {
            dst_px.copy_from_slice(src_px);
        } else {
            let af = a as f32 / 255.0;
            dst_px[0] = (src_px[0] as f32 / af).min(255.0) as u8;
            dst_px[1] = (src_px[1] as f32 / af).min(255.0) as u8;
            dst_px[2] = (src_px[2] as f32 / af).min(255.0) as u8;
            dst_px[3] = a;
        }
    }

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    let file = File::create(out_path).map_err(|e| format!("create {}: {e}", out_path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), pw, ph);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| format!("png header: {e}"))?;
    writer
        .write_image_data(&rgba)
        .map_err(|e| format!("png write: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rhea_core::{ProbeReport, RecentClip};

    use super::*;

    fn sample_state(mode: RecorderMode) -> AppState {
        let mut state = AppState::new(
            ThemeMode::Dark,
            RheaConfig::default(),
            ProbeReport::default(),
        );
        state.mode = mode;
        state.stats.fps = 60.0;
        state.stats.buffer_used_bytes = 37_100_000;
        state.stats.buffer_cap_bytes = 45_000_000;
        state.stats.buffer_duration_secs = 26.0;
        state.recent_clips = vec![RecentClip {
            file_name: "Rhea_2026-11-26_21-12-08.mp4".into(),
            path: PathBuf::from("~/Videos/Rhea/Rhea_2026-11-26_21-12-08.mp4"),
            size_bytes: 40_800_000,
            duration_secs: 30.0,
            timestamp_label: "2m ago".into(),
        }];
        state
    }

    #[test]
    fn all_hit_zones_stay_within_default_viewport_and_cover_core_actions() {
        let state = sample_state(RecorderMode::Armed);
        let mut pixmap = Pixmap::new(DEFAULT_WIDTH, DEFAULT_HEIGHT).expect("pixmap");
        let layout = render_ui(&mut pixmap, &state, 1.0, None);

        for h in &layout.hits {
            assert!(
                h.rect.x >= 0.0 && h.rect.y >= 0.0,
                "negative hit rect: {:?}",
                h
            );
            assert!(
                h.rect.x + h.rect.w <= DEFAULT_WIDTH as f32 + 0.5,
                "hit rect overflows width: {:?}",
                h
            );
            assert!(
                h.rect.y + h.rect.h <= DEFAULT_HEIGHT as f32 + 0.5,
                "hit rect overflows height: {:?}",
                h
            );
        }

        let actions: Vec<&UiAction> = layout.hits.iter().map(|h| &h.action).collect();
        assert!(actions.contains(&&UiAction::SaveReplay));
        assert!(actions.contains(&&UiAction::ToggleArm));
        assert!(actions.contains(&&UiAction::ToggleRecord));
        assert!(actions.contains(&&UiAction::CycleGpu));
        assert!(actions.contains(&&UiAction::ToggleDesktopAudio));
        assert!(actions.contains(&&UiAction::CycleDesktopAudioDevice));
        assert!(actions.contains(&&UiAction::ToggleMicAudio));
        assert!(actions.contains(&&UiAction::CycleMicDevice));
        assert!(actions.contains(&&UiAction::ToggleAudioMixMode));
        assert!(actions.contains(&&UiAction::OpenClip(0)));
        assert!(actions.contains(&&UiAction::DeleteClip(0)));
        assert!(actions.contains(&&UiAction::OpenClipsFolder));
        assert!(actions.contains(&&UiAction::ToggleShortcuts));
        assert!(actions.contains(&&UiAction::ToggleTheme));

        assert_eq!(layout.sliders.len(), 2);
        for s in &layout.sliders {
            assert!(s.rect.x >= 0.0 && s.rect.y >= 0.0);
            assert!(s.rect.x + s.rect.w <= DEFAULT_WIDTH as f32 + 0.5);
            assert!(s.rect.y + s.rect.h <= DEFAULT_HEIGHT as f32 + 0.5);
            assert_eq!(s.value_at_x(s.track_x), 0);
            assert_eq!(s.value_at_x(s.track_x + s.track_w * 0.5), 100);
            assert_eq!(
                s.value_at_x(s.track_x + s.track_w),
                RheaConfig::MAX_AUDIO_VOLUME_PCT
            );
        }
        assert!(layout.slider(SliderKind::DesktopVolume).is_some());
        assert!(layout.slider(SliderKind::MicVolume).is_some());
    }

    #[test]
    fn volume_slider_clamps_snaps_and_respects_shortcuts_modal() {
        let mut state = sample_state(RecorderMode::Armed);
        let mut pixmap = Pixmap::new(DEFAULT_WIDTH, DEFAULT_HEIGHT).expect("pixmap");
        let layout = render_ui(&mut pixmap, &state, 1.0, None);
        let s = layout
            .slider(SliderKind::DesktopVolume)
            .expect("desktop slider");
        assert_eq!(s.value_at_x(s.track_x - 50.0), 0);
        assert_eq!(s.value_at_x(s.track_x + s.track_w + 50.0), 200);
        // Magnetic unity snap around 100%
        assert_eq!(s.value_at_x(s.track_x + s.track_w * 0.505), 100);

        state.show_shortcuts = true;
        let modal_layout = render_ui(&mut pixmap, &state, 1.0, None);
        assert!(modal_layout.sliders.is_empty());
    }

    #[test]
    fn delete_clip_hit_takes_precedence_over_open_clip_row() {
        let state = sample_state(RecorderMode::Armed);
        let mut pixmap = Pixmap::new(DEFAULT_WIDTH, DEFAULT_HEIGHT).expect("pixmap");
        let layout = render_ui(&mut pixmap, &state, 1.0, None);

        let del = layout
            .hits
            .iter()
            .find(|h| h.action == UiAction::DeleteClip(0))
            .expect("delete button hit zone");
        let cx = del.rect.x + del.rect.w * 0.5;
        let cy = del.rect.y + del.rect.h * 0.5;
        assert_eq!(layout.hit_test(cx, cy), Some(UiAction::DeleteClip(0)));
    }

    #[test]
    fn idle_mode_disables_save_clip_and_recording_disables_replay_toggle() {
        let idle = sample_state(RecorderMode::Idle);
        let mut pixmap = Pixmap::new(DEFAULT_WIDTH, DEFAULT_HEIGHT).expect("pixmap");
        let idle_layout = render_ui(&mut pixmap, &idle, 1.0, None);
        assert!(
            !idle_layout
                .hits
                .iter()
                .any(|h| h.action == UiAction::SaveReplay)
        );
        assert!(
            idle_layout
                .hits
                .iter()
                .any(|h| h.action == UiAction::ToggleArm)
        );

        let rec = sample_state(RecorderMode::Recording);
        let rec_layout = render_ui(&mut pixmap, &rec, 1.0, None);
        assert!(
            !rec_layout
                .hits
                .iter()
                .any(|h| h.action == UiAction::ToggleArm)
        );
        assert!(
            rec_layout
                .hits
                .iter()
                .any(|h| h.action == UiAction::ToggleRecord)
        );
    }

    #[test]
    fn audio_mix_mode_only_binds_unselected_segment() {
        let mut state = sample_state(RecorderMode::Armed);
        state.config.audio_mix_mode = AudioMixMode::SingleMixed;
        let mut pixmap = Pixmap::new(DEFAULT_WIDTH, DEFAULT_HEIGHT).expect("pixmap");
        let layout = render_ui(&mut pixmap, &state, 1.0, None);
        let mix_hits: Vec<_> = layout
            .hits
            .iter()
            .filter(|h| h.action == UiAction::ToggleAudioMixMode)
            .collect();
        assert_eq!(mix_hits.len(), 1);
    }

    #[test]
    fn crash_notice_offers_a_report_until_one_is_saved() {
        let mut state = sample_state(RecorderMode::Idle);
        state.stats.last_status_message = None;
        state.diagnostic_error = None;
        state.previous_run_crashed = true;
        let mut pixmap = Pixmap::new(DEFAULT_WIDTH, DEFAULT_HEIGHT).expect("pixmap");
        let offers = |layout: &FrameLayout| {
            layout
                .hits
                .iter()
                .any(|h| h.action == UiAction::SaveDebugReport)
        };
        assert!(offers(&render_ui(&mut pixmap, &state, 1.0, None)));
        state.apply_action(UiAction::SaveDebugReport);
        assert!(!offers(&render_ui(&mut pixmap, &state, 1.0, None)));
    }

    #[test]
    fn shortcuts_modal_exposes_hotkey_capture_reset_and_stays_in_bounds() {
        let mut state = sample_state(RecorderMode::Armed);
        state.show_shortcuts = true;
        let mut pixmap = Pixmap::new(DEFAULT_WIDTH, DEFAULT_HEIGHT).expect("pixmap");
        let layout = render_ui(&mut pixmap, &state, 1.0, None);

        for h in &layout.hits {
            assert!(h.rect.x >= 0.0 && h.rect.y >= 0.0, "negative hit: {:?}", h);
            assert!(
                h.rect.x + h.rect.w <= DEFAULT_WIDTH as f32 + 0.5,
                "hit rect overflows width: {:?}",
                h
            );
            assert!(
                h.rect.y + h.rect.h <= DEFAULT_HEIGHT as f32 + 0.5,
                "hit rect overflows height: {:?}",
                h
            );
        }

        for slot in HotkeySlot::ALL {
            let hit = layout
                .hits
                .iter()
                .find(|h| h.action == UiAction::StartHotkeyCapture(slot))
                .expect("hotkey slot pill hit zone");
            let cx = hit.rect.x + hit.rect.w * 0.5;
            let cy = hit.rect.y + hit.rect.h * 0.5;
            assert_eq!(
                layout.hit_test(cx, cy),
                Some(UiAction::StartHotkeyCapture(slot))
            );
        }

        let reset = layout
            .hits
            .iter()
            .find(|h| h.action == UiAction::ResetHotkeys)
            .expect("reset defaults hit zone");
        assert_eq!(
            layout.hit_test(
                reset.rect.x + reset.rect.w * 0.5,
                reset.rect.y + reset.rect.h * 0.5
            ),
            Some(UiAction::ResetHotkeys)
        );
        assert!(
            layout
                .hits
                .iter()
                .any(|h| h.action == UiAction::CancelHotkeyCapture)
        );
        assert_eq!(layout.hit_test(8.0, 8.0), Some(UiAction::ToggleShortcuts));

        for action in [UiAction::ToggleDebugMode, UiAction::SaveDebugReport] {
            let hit = layout
                .hits
                .iter()
                .find(|h| h.action == action)
                .expect("troubleshooting hit zone");
            assert_eq!(
                layout.hit_test(hit.rect.x + hit.rect.w * 0.5, hit.rect.y + hit.rect.h * 0.5),
                Some(action)
            );
        }

        // Capture mode renders cleanly as well
        state.recording_hotkey = Some(HotkeySlot::SaveReplay);
        state.hotkey_error = Some("Alt+F10 already in use".to_string());
        let cap_layout = render_ui(&mut pixmap, &state, 1.0, None);
        assert!(
            cap_layout
                .hits
                .iter()
                .any(|h| h.action == UiAction::StartHotkeyCapture(HotkeySlot::SaveReplay))
        );
    }
}
