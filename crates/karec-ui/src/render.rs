//! Karec compact control HUD layout, interactive hit-testing, and offscreen PNG screenshot export.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use karec_core::{
    AppState, AudioMixMode, KarecConfig, Palette, RADIUS_FIELD, RADIUS_PAD, RADIUS_PANEL,
    RADIUS_SEGMENT, RecorderMode, ResolutionPreset, SHORTCUTS, UiAction, VideoCodec, format_bytes,
    format_clock_mmss, format_duration_sec,
};
use tiny_skia::Pixmap;

use crate::draw::{Canvas, FontWeight, Rect};

pub const DEFAULT_WIDTH: u32 = 560;
pub const DEFAULT_HEIGHT: u32 = 780;

#[derive(Debug, Clone)]
pub struct HitZone {
    pub rect: Rect,
    pub action: UiAction,
}

#[derive(Debug, Clone, Default)]
pub struct FrameLayout {
    pub hits: Vec<HitZone>,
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
}

pub fn render_ui(
    pixmap: &mut Pixmap,
    state: &AppState,
    scale: f32,
    hover: Option<(f32, f32)>,
) -> FrameLayout {
    let pal = Palette::for_mode(state.theme);
    let logical_w = pixmap.width() as f32 / scale;
    let logical_h = pixmap.height() as f32 / scale;

    let mut canvas = Canvas::new(pixmap, scale);
    canvas.clear(pal.bg);

    let mut layout = FrameLayout::default();
    let pad = 18.0f32;
    let content_w = (logical_w - pad * 2.0).max(320.0);
    let mut y = 16.0f32;

    // 1. Header bar
    draw_header(
        &mut canvas,
        &mut layout,
        state,
        pal,
        pad,
        y,
        content_w,
        hover,
    );
    y += 46.0;

    // 2. Live Status + Buffer + Action Card
    let hero_h = 152.0f32;
    draw_hero_card(
        &mut canvas,
        &mut layout,
        state,
        pal,
        Rect::new(pad, y, content_w, hero_h),
        hover,
    );
    y += hero_h + 12.0;

    // 3. Capture & Multi-GPU Hardware Card
    let cap_h = 228.0f32;
    draw_capture_card(
        &mut canvas,
        &mut layout,
        state,
        pal,
        Rect::new(pad, y, content_w, cap_h),
        hover,
    );
    y += cap_h + 12.0;

    // 4. Audio Card (toggles + output/microphone device selectors)
    let audio_h = 146.0f32;
    draw_audio_card(
        &mut canvas,
        &mut layout,
        state,
        pal,
        Rect::new(pad, y, content_w, audio_h),
        hover,
    );
    y += audio_h + 12.0;

    // 5. Recent Clips Card (fills remaining height)
    let clips_h = (logical_h - y - 16.0).max(116.0);
    draw_clips_card(
        &mut canvas,
        &mut layout,
        state,
        pal,
        Rect::new(pad, y, content_w, clips_h),
        hover,
    );

    // 6. Optional Shortcuts Modal (`?`)
    if state.show_shortcuts {
        draw_shortcuts_modal(&mut canvas, &mut layout, pal, logical_w, logical_h, hover);
    }

    layout
}

#[allow(clippy::too_many_arguments)]
fn draw_header(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    state: &AppState,
    pal: &Palette,
    x: f32,
    y: f32,
    w: f32,
    hover: Option<(f32, f32)>,
) {
    // Brand mark + title
    let tile_bg = match state.theme {
        karec_core::ThemeMode::Dark => pal.surface,
        karec_core::ThemeMode::Light => karec_core::Color::rgb(0x22, 0x22, 0x22),
    };
    c.draw_karec_mark(x, y + 2.0, 30.0, tile_bg, pal.red);
    c.draw_text(
        "KAREC",
        x + 40.0,
        y + 7.0,
        16.0,
        FontWeight::SemiBold,
        pal.text,
    );

    // Live Mode Pill
    let pill_text = match state.mode {
        RecorderMode::Recording => format!(
            "REC {}",
            format_clock_mmss(state.stats.recording_elapsed_secs)
        ),
        other => other.badge_label().to_string(),
    };
    let pill_w = c.measure_text(&pill_text, 11.5, FontWeight::SemiBold) + 30.0;
    let pill_rect = Rect::new(x + 114.0, y + 5.0, pill_w, 24.0);
    c.fill_round_rect(pill_rect, 12.0, pal.panel);
    c.stroke_round_rect(pill_rect, 12.0, 1.0, pal.line_strong);

    let dot_x = pill_rect.x + 12.0;
    let dot_y = pill_rect.y + 12.0;
    if state.mode.is_active() {
        c.stroke_circle(dot_x, dot_y, 5.2, 1.3, pal.red);
        c.fill_circle(dot_x, dot_y, 2.5, pal.red);
    } else {
        c.fill_circle(dot_x, dot_y, 3.5, pal.faint);
    }
    c.draw_text(
        &pill_text,
        pill_rect.x + 22.0,
        pill_rect.y + 6.0,
        11.5,
        FontWeight::SemiBold,
        if state.mode.is_active() {
            pal.text
        } else {
            pal.muted
        },
    );

    // Right utility buttons: Folder, Theme, Shortcuts (?)
    let btn_sz = 30.0;
    let help_rect = Rect::new(x + w - btn_sz, y + 2.0, btn_sz, btn_sz);
    let theme_rect = Rect::new(help_rect.x - btn_sz - 8.0, y + 2.0, btn_sz, btn_sz);
    let folder_rect = Rect::new(theme_rect.x - btn_sz - 8.0, y + 2.0, btn_sz, btn_sz);

    draw_icon_btn(
        c,
        layout,
        help_rect,
        HeaderIcon::Help,
        UiAction::ToggleShortcuts,
        pal,
        hover,
    );
    draw_icon_btn(
        c,
        layout,
        theme_rect,
        match state.theme {
            karec_core::ThemeMode::Dark => HeaderIcon::Sun,
            karec_core::ThemeMode::Light => HeaderIcon::Moon,
        },
        UiAction::ToggleTheme,
        pal,
        hover,
    );
    draw_icon_btn(
        c,
        layout,
        folder_rect,
        HeaderIcon::Folder,
        UiAction::OpenClipsFolder,
        pal,
        hover,
    );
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
    c.fill_round_rect(rect, RADIUS_FIELD, bg);
    c.stroke_round_rect(rect, RADIUS_FIELD, 1.0, pal.line);

    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    let fg = pal.text;

    match icon {
        HeaderIcon::Help => {
            c.draw_text_centered("?", rect, 12.5, FontWeight::SemiBold, fg);
        }
        HeaderIcon::Close => {
            c.stroke_line(cx - 4.5, cy - 4.5, cx + 4.5, cy + 4.5, 1.5, fg);
            c.stroke_line(cx + 4.5, cy - 4.5, cx - 4.5, cy + 4.5, 1.5, fg);
        }
        HeaderIcon::Folder => {
            // Minimal stroked folder outline (Lucide-style 1.4px)
            let x0 = cx - 6.5;
            let y0 = cy - 4.5;
            // Tab top + angled shoulder
            c.stroke_line(x0, y0, x0 + 4.5, y0, 1.4, fg);
            c.stroke_line(x0 + 4.5, y0, x0 + 6.2, y0 + 2.0, 1.4, fg);
            c.stroke_line(x0 + 6.2, y0 + 2.0, x0 + 13.0, y0 + 2.0, 1.4, fg);
            // Left, right, bottom walls
            c.stroke_line(x0, y0, x0, y0 + 9.5, 1.4, fg);
            c.stroke_line(x0 + 13.0, y0 + 2.0, x0 + 13.0, y0 + 9.5, 1.4, fg);
            c.stroke_line(x0, y0 + 9.5, x0 + 13.0, y0 + 9.5, 1.4, fg);
        }
        HeaderIcon::Sun => {
            c.stroke_circle(cx, cy, 3.2, 1.4, fg);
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
                    cx + dx * 5.2,
                    cy + dy * 5.2,
                    cx + dx * 6.8,
                    cy + dy * 6.8,
                    1.3,
                    fg,
                );
            }
        }
        HeaderIcon::Moon => {
            // Crescent moon using filled circle masked by button bg
            c.fill_circle(cx - 0.5, cy, 5.4, fg);
            c.fill_circle(cx + 2.6, cy - 1.8, 4.6, bg);
        }
    }

    layout.hits.push(HitZone { rect, action });
}

fn draw_hero_card(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    state: &AppState,
    pal: &Palette,
    r: Rect,
    hover: Option<(f32, f32)>,
) {
    c.fill_round_rect(r, RADIUS_PAD, pal.panel);
    c.stroke_round_rect(r, RADIUS_PAD, 1.0, pal.line);

    let ix = r.x + 16.0;
    let iw = r.w - 32.0;

    // Row 1: Vendor badge + Encoder label + Zero-Copy + FPS
    let vendor_lbl = state.stats.active_vendor.short_label();
    let v_w = c.measure_text(vendor_lbl, 10.5, FontWeight::SemiBold) + 16.0;
    let v_rect = Rect::new(ix, r.y + 14.0, v_w, 22.0);
    c.fill_round_rect(v_rect, 6.0, pal.surface);
    c.stroke_round_rect(v_rect, 6.0, 1.0, pal.line_strong);
    c.draw_text_centered(vendor_lbl, v_rect, 10.5, FontWeight::SemiBold, pal.text);

    let enc_text = truncate_str(&state.stats.active_encoder_label, 42);
    c.draw_text(
        &enc_text,
        v_rect.x + v_rect.w + 10.0,
        r.y + 18.0,
        13.0,
        FontWeight::Medium,
        pal.text,
    );

    let zc_label = if state.stats.zero_copy {
        "ZERO-COPY"
    } else {
        "CROSS-GPU"
    };
    let zc_w = c.measure_text(zc_label, 10.0, FontWeight::SemiBold) + 14.0;
    let zc_rect = Rect::new(ix + iw - zc_w, r.y + 15.0, zc_w, 20.0);
    c.fill_round_rect(zc_rect, 6.0, pal.surface);
    c.draw_text_centered(
        zc_label,
        zc_rect,
        10.0,
        FontWeight::SemiBold,
        if state.stats.zero_copy {
            pal.muted
        } else {
            pal.amber
        },
    );

    // Row 2: Replay Buffer progress bar
    let meta_y = r.y + 48.0;
    let left_meta = if let Some(msg) = &state.stats.last_status_message {
        truncate_str(msg, 54)
    } else if let Some(err) = &state.diagnostic_error {
        truncate_str(err, 54)
    } else {
        format!(
            "Replay Buffer · {}s window · {:.0} fps · {} dropped",
            state.config.replay_seconds, state.stats.fps, state.stats.dropped_frames
        )
    };
    let left_color = if state.diagnostic_error.is_some() {
        pal.amber
    } else {
        pal.muted
    };
    c.draw_text(
        &left_meta,
        ix,
        meta_y,
        11.5,
        FontWeight::Regular,
        left_color,
    );

    let right_meta = format!(
        "{} / {}",
        format_bytes(state.stats.buffer_used_bytes as u64),
        format_bytes(state.stats.buffer_cap_bytes as u64)
    );
    let rw = c.measure_text(&right_meta, 11.5, FontWeight::Medium);
    c.draw_text(
        &right_meta,
        ix + iw - rw,
        meta_y,
        11.5,
        FontWeight::Medium,
        pal.text,
    );

    let bar_rect = Rect::new(ix, r.y + 70.0, iw, 8.0);
    c.fill_round_rect(bar_rect, 4.0, pal.surface);
    let frac = if state.stats.buffer_cap_bytes > 0 {
        (state.stats.buffer_used_bytes as f32 / state.stats.buffer_cap_bytes as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    if frac > 0.005 {
        let fill_w = (iw * frac).max(8.0);
        c.fill_round_rect(
            Rect::new(bar_rect.x, bar_rect.y, fill_w, bar_rect.h),
            4.0,
            pal.lit,
        );
    }

    // Row 3: Primary Controls (Arm Replay, Save Clip, Record)
    let btn_y = r.y + 96.0;
    let btn_h = 40.0;
    let gap = 10.0;
    let btn_w = (iw - gap * 2.0) / 3.0;

    let arm_rect = Rect::new(ix, btn_y, btn_w, btn_h);
    let save_rect = Rect::new(ix + btn_w + gap, btn_y, btn_w, btn_h);
    let rec_rect = Rect::new(ix + (btn_w + gap) * 2.0, btn_y, btn_w, btn_h);

    let armed = state.mode == RecorderMode::Armed;
    let recording = state.mode == RecorderMode::Recording;

    draw_primary_btn(
        c,
        layout,
        arm_rect,
        if armed { "Disarm" } else { "Arm Replay" },
        !armed && !recording,
        armed,
        UiAction::ToggleArm,
        pal,
        hover,
    );
    draw_primary_btn(
        c,
        layout,
        save_rect,
        "Save Clip",
        armed,
        false,
        UiAction::SaveReplay,
        pal,
        hover,
    );
    draw_primary_btn(
        c,
        layout,
        rec_rect,
        if recording { "Stop Rec" } else { "Record" },
        false,
        recording,
        UiAction::ToggleRecord,
        pal,
        hover,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_primary_btn(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    rect: Rect,
    label: &str,
    solid_lit: bool,
    red_dot: bool,
    action: UiAction,
    pal: &Palette,
    hover: Option<(f32, f32)>,
) {
    let hovered = hover.is_some_and(|(hx, hy)| rect.contains(hx, hy));
    let bg = if solid_lit {
        pal.lit
    } else if hovered {
        pal.surface_2
    } else {
        pal.surface
    };
    let fg = if solid_lit { pal.on_lit } else { pal.text };
    c.fill_round_rect(rect, RADIUS_SEGMENT, bg);
    if !solid_lit {
        c.stroke_round_rect(
            rect,
            RADIUS_SEGMENT,
            1.0,
            if red_dot { pal.line_strong } else { pal.line },
        );
    }

    if red_dot {
        let tw = c.measure_text(label, 13.0, FontWeight::SemiBold);
        let start_x = rect.x + (rect.w - (tw + 14.0)) * 0.5;
        let cy = rect.y + rect.h * 0.5;
        c.fill_circle(start_x + 4.0, cy, 4.0, pal.red);
        c.draw_text(
            label,
            start_x + 14.0,
            rect.y + (rect.h - 14.5) * 0.5,
            13.0,
            FontWeight::SemiBold,
            fg,
        );
    } else {
        c.draw_text_centered(label, rect, 13.0, FontWeight::SemiBold, fg);
    }
    layout.hits.push(HitZone { rect, action });
}

fn draw_capture_card(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    state: &AppState,
    pal: &Palette,
    r: Rect,
    hover: Option<(f32, f32)>,
) {
    c.fill_round_rect(r, RADIUS_PAD, pal.panel);
    c.stroke_round_rect(r, RADIUS_PAD, 1.0, pal.line);

    let ix = r.x + 16.0;
    let iw = r.w - 32.0;
    c.draw_text(
        "CAPTURE & HARDWARE",
        ix,
        r.y + 14.0,
        10.5,
        FontWeight::SemiBold,
        pal.muted,
    );

    let label_w = 112.0;
    let ctrl_x = ix + label_w;
    let ctrl_w = iw - label_w;
    let mut row_y = r.y + 38.0;
    let row_h = 30.0;
    let row_step = 36.0;

    // Row 1: GPU Adapter
    c.draw_text(
        "GPU Adapter",
        ix,
        row_y + 8.0,
        12.5,
        FontWeight::Medium,
        pal.muted,
    );
    let gpu_rect = Rect::new(ctrl_x, row_y, ctrl_w, row_h);
    let gpu_hover = hover.is_some_and(|(hx, hy)| gpu_rect.contains(hx, hy));
    c.fill_round_rect(
        gpu_rect,
        RADIUS_FIELD,
        if gpu_hover {
            pal.surface_2
        } else {
            pal.surface
        },
    );
    c.stroke_round_rect(gpu_rect, RADIUS_FIELD, 1.0, pal.line);
    let gpu_text = truncate_str(&state.gpu_selection_label(), 38);
    c.draw_text(
        &gpu_text,
        gpu_rect.x + 12.0,
        row_y + 8.0,
        12.0,
        FontWeight::Medium,
        pal.text,
    );
    let hint = "Cycle";
    let hw = c.measure_text(hint, 10.5, FontWeight::Medium);
    c.draw_text(
        hint,
        gpu_rect.x + gpu_rect.w - hw - 10.0,
        row_y + 9.0,
        10.5,
        FontWeight::Medium,
        pal.faint,
    );
    layout.hits.push(HitZone {
        rect: gpu_rect,
        action: UiAction::CycleGpu,
    });
    row_y += row_step;

    // Row 2: Codec (H.264 / HEVC / AV1)
    c.draw_text(
        "Video Codec",
        ix,
        row_y + 8.0,
        12.5,
        FontWeight::Medium,
        pal.muted,
    );
    let codecs: Vec<(&str, bool, UiAction)> = VideoCodec::ALL
        .iter()
        .map(|&codec| {
            (
                codec.label(),
                state.config.codec == codec,
                UiAction::SetCodec(codec),
            )
        })
        .collect();
    draw_segmented(
        c,
        layout,
        Rect::new(ctrl_x, row_y, ctrl_w, row_h),
        &codecs,
        pal,
        hover,
    );
    row_y += row_step;

    // Row 3: Resolution + FPS
    c.draw_text(
        "Resolution",
        ix,
        row_y + 8.0,
        12.5,
        FontWeight::Medium,
        pal.muted,
    );
    let res_w = ctrl_w * 0.64;
    let fps_w = ctrl_w - res_w - 8.0;
    let res_opts: Vec<(&str, bool, UiAction)> = ResolutionPreset::ALL
        .iter()
        .map(|&rp| {
            (
                rp.label(),
                state.config.resolution == rp,
                UiAction::SetResolution(rp),
            )
        })
        .collect();
    draw_segmented(
        c,
        layout,
        Rect::new(ctrl_x, row_y, res_w, row_h),
        &res_opts,
        pal,
        hover,
    );

    let fps_opts = [
        ("30", state.config.fps == 30, UiAction::SetFps(30)),
        ("60", state.config.fps == 60, UiAction::SetFps(60)),
    ];
    draw_segmented(
        c,
        layout,
        Rect::new(ctrl_x + res_w + 8.0, row_y, fps_w, row_h),
        &fps_opts,
        pal,
        hover,
    );
    row_y += row_step;

    // Row 4: Bitrate
    c.draw_text(
        "Bitrate",
        ix,
        row_y + 8.0,
        12.5,
        FontWeight::Medium,
        pal.muted,
    );
    let bitrates = [
        (
            "6 Mbps",
            state.config.bitrate_kbps == 6_000,
            UiAction::SetBitrateKbps(6_000),
        ),
        (
            "12 Mbps",
            state.config.bitrate_kbps == 12_000,
            UiAction::SetBitrateKbps(12_000),
        ),
        (
            "20 Mbps",
            state.config.bitrate_kbps == 20_000,
            UiAction::SetBitrateKbps(20_000),
        ),
        (
            "35 Mbps",
            state.config.bitrate_kbps == 35_000,
            UiAction::SetBitrateKbps(35_000),
        ),
    ];
    draw_segmented(
        c,
        layout,
        Rect::new(ctrl_x, row_y, ctrl_w, row_h),
        &bitrates,
        pal,
        hover,
    );
    row_y += row_step;

    // Row 5: Replay Window
    c.draw_text(
        "Replay Length",
        ix,
        row_y + 8.0,
        12.5,
        FontWeight::Medium,
        pal.muted,
    );
    let windows: Vec<(&str, bool, UiAction)> = KarecConfig::REPLAY_CHOICES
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
                UiAction::SetReplaySeconds(s),
            )
        })
        .collect();
    draw_segmented(
        c,
        layout,
        Rect::new(ctrl_x, row_y, ctrl_w, row_h),
        &windows,
        pal,
        hover,
    );
}

fn draw_audio_card(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    state: &AppState,
    pal: &Palette,
    r: Rect,
    hover: Option<(f32, f32)>,
) {
    c.fill_round_rect(r, RADIUS_PAD, pal.panel);
    c.stroke_round_rect(r, RADIUS_PAD, 1.0, pal.line);

    let ix = r.x + 16.0;
    let iw = r.w - 32.0;
    c.draw_text(
        "AUDIO",
        ix,
        r.y + 12.0,
        10.5,
        FontWeight::SemiBold,
        pal.muted,
    );

    let gap = 8.0;
    let bw = (iw - gap * 2.0) / 3.0;
    let by = r.y + 32.0;
    let bh = 30.0;

    let desktop_lbl = if state.config.desktop_audio_enabled {
        "Desktop: On"
    } else {
        "Desktop: Off"
    };
    let mic_lbl = if state.config.mic_enabled {
        "Mic: On"
    } else {
        "Mic: Muted"
    };
    let mix_lbl = match state.config.audio_mix_mode {
        AudioMixMode::SingleMixed => "1 Track (Mix)",
        AudioMixMode::DualTrack => "2 Tracks (MP4)",
    };

    draw_toggle_pill(
        c,
        layout,
        Rect::new(ix, by, bw, bh),
        desktop_lbl,
        state.config.desktop_audio_enabled,
        UiAction::ToggleDesktopAudio,
        pal,
        hover,
    );
    draw_toggle_pill(
        c,
        layout,
        Rect::new(ix + bw + gap, by, bw, bh),
        mic_lbl,
        state.config.mic_enabled,
        UiAction::ToggleMicAudio,
        pal,
        hover,
    );
    draw_toggle_pill(
        c,
        layout,
        Rect::new(ix + (bw + gap) * 2.0, by, bw, bh),
        mix_lbl,
        state.config.audio_mix_mode == AudioMixMode::DualTrack,
        UiAction::ToggleAudioMixMode,
        pal,
        hover,
    );

    let label_w = 112.0;
    let ctrl_x = ix + label_w;
    let ctrl_w = iw - label_w;
    let row_h = 30.0;

    // Row 2: Desktop Output Device (WASAPI loopback)
    let out_y = by + bh + 8.0;
    let out_label = state.desktop_audio_device_label();
    draw_device_selector_row(
        c,
        layout,
        ix,
        out_y,
        ctrl_x,
        ctrl_w,
        row_h,
        "Desktop Output",
        &out_label,
        state.config.desktop_audio_enabled,
        UiAction::CycleDesktopAudioDevice,
        pal,
        hover,
    );

    // Row 3: Microphone Input Device (WASAPI capture)
    let mic_y = out_y + row_h + 6.0;
    let mic_label = state.mic_device_label();
    draw_device_selector_row(
        c,
        layout,
        ix,
        mic_y,
        ctrl_x,
        ctrl_w,
        row_h,
        "Microphone",
        &mic_label,
        state.config.mic_enabled,
        UiAction::CycleMicDevice,
        pal,
        hover,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_device_selector_row(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    label_x: f32,
    row_y: f32,
    ctrl_x: f32,
    ctrl_w: f32,
    row_h: f32,
    title: &str,
    value: &str,
    enabled: bool,
    action: UiAction,
    pal: &Palette,
    hover: Option<(f32, f32)>,
) {
    c.draw_text(
        title,
        label_x,
        row_y + 8.0,
        12.5,
        FontWeight::Medium,
        pal.muted,
    );
    let rect = Rect::new(ctrl_x, row_y, ctrl_w, row_h);
    let hovered = hover.is_some_and(|(hx, hy)| rect.contains(hx, hy));
    c.fill_round_rect(
        rect,
        RADIUS_FIELD,
        if hovered { pal.surface_2 } else { pal.surface },
    );
    c.stroke_round_rect(rect, RADIUS_FIELD, 1.0, pal.line);

    let text = truncate_str(value, 36);
    c.draw_text(
        &text,
        rect.x + 12.0,
        row_y + 8.0,
        12.0,
        FontWeight::Medium,
        if enabled { pal.text } else { pal.muted },
    );

    let hint = "Cycle";
    let hw = c.measure_text(hint, 10.5, FontWeight::Medium);
    c.draw_text(
        hint,
        rect.x + rect.w - hw - 10.0,
        row_y + 9.0,
        10.5,
        FontWeight::Medium,
        pal.faint,
    );
    layout.hits.push(HitZone { rect, action });
}

#[allow(clippy::too_many_arguments)]
fn draw_toggle_pill(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    rect: Rect,
    label: &str,
    active: bool,
    action: UiAction,
    pal: &Palette,
    hover: Option<(f32, f32)>,
) {
    let hovered = hover.is_some_and(|(hx, hy)| rect.contains(hx, hy));
    let bg = if active {
        pal.lit
    } else if hovered {
        pal.surface_2
    } else {
        pal.surface
    };
    let fg = if active { pal.on_lit } else { pal.muted };
    c.fill_round_rect(rect, RADIUS_FIELD, bg);
    if !active {
        c.stroke_round_rect(rect, RADIUS_FIELD, 1.0, pal.line);
    }
    c.draw_text_centered(label, rect, 11.5, FontWeight::Medium, fg);
    layout.hits.push(HitZone { rect, action });
}

fn draw_segmented(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    container: Rect,
    items: &[(&str, bool, UiAction)],
    pal: &Palette,
    hover: Option<(f32, f32)>,
) {
    c.fill_round_rect(container, RADIUS_FIELD, pal.surface);
    c.stroke_round_rect(container, RADIUS_FIELD, 1.0, pal.line);
    if items.is_empty() {
        return;
    }
    let pad = 3.0;
    let inner_w = (container.w - pad * 2.0).max(1.0);
    let item_w = inner_w / items.len() as f32;
    for (i, (label, selected, action)) in items.iter().enumerate() {
        let ir = Rect::new(
            container.x + pad + i as f32 * item_w,
            container.y + pad,
            item_w,
            container.h - pad * 2.0,
        );
        let hovered = hover.is_some_and(|(hx, hy)| ir.contains(hx, hy));
        if *selected {
            c.fill_round_rect(ir, RADIUS_FIELD - 2.0, pal.lit);
        } else if hovered {
            c.fill_round_rect(ir, RADIUS_FIELD - 2.0, pal.surface_2);
        }
        c.draw_text_centered(
            label,
            ir,
            11.5,
            if *selected {
                FontWeight::SemiBold
            } else {
                FontWeight::Medium
            },
            if *selected { pal.on_lit } else { pal.muted },
        );
        layout.hits.push(HitZone {
            rect: ir,
            action: action.clone(),
        });
    }
}

fn draw_clips_card(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    state: &AppState,
    pal: &Palette,
    r: Rect,
    hover: Option<(f32, f32)>,
) {
    c.fill_round_rect(r, RADIUS_PAD, pal.panel);
    c.stroke_round_rect(r, RADIUS_PAD, 1.0, pal.line);

    let ix = r.x + 16.0;
    let iw = r.w - 32.0;
    c.draw_text(
        "RECENT CLIPS",
        ix,
        r.y + 14.0,
        10.5,
        FontWeight::SemiBold,
        pal.muted,
    );

    let dir_str = truncate_str(&state.config.output_dir.to_string_lossy(), 36);
    let dw = c.measure_text(&dir_str, 11.0, FontWeight::Regular);
    c.draw_text(
        &dir_str,
        ix + iw - dw,
        r.y + 14.0,
        11.0,
        FontWeight::Regular,
        pal.faint,
    );

    if state.recent_clips.is_empty() {
        let msg = "No clips saved yet — press Alt+F10 while armed to save a faststart .mp4";
        let mw = c.measure_text(msg, 12.0, FontWeight::Regular);
        c.draw_text(
            msg,
            r.x + (r.w - mw) * 0.5,
            r.y + r.h * 0.5,
            12.0,
            FontWeight::Regular,
            pal.muted,
        );
        return;
    }

    let mut cy = r.y + 38.0;
    let row_h = 32.0;
    let max_rows = ((r.h - 46.0) / (row_h + 6.0)).floor().max(1.0) as usize;
    for (idx, clip) in state.recent_clips.iter().take(max_rows).enumerate() {
        let row = Rect::new(ix, cy, iw, row_h);
        let hovered = hover.is_some_and(|(hx, hy)| row.contains(hx, hy));
        c.fill_round_rect(
            row,
            RADIUS_FIELD,
            if hovered { pal.surface_2 } else { pal.surface },
        );
        c.stroke_round_rect(row, RADIUS_FIELD, 1.0, pal.line);

        let name = truncate_str(&clip.file_name, 33);
        c.draw_text(
            &name,
            row.x + 12.0,
            row.y + 9.0,
            12.0,
            FontWeight::Medium,
            pal.text,
        );

        let meta = format!(
            "{} · {} · {}",
            format_duration_sec(clip.duration_secs),
            format_bytes(clip.size_bytes),
            clip.timestamp_label
        );
        let del_rect = Rect::new(row.x + row.w - 30.0, row.y + 4.0, 24.0, 24.0);
        let open_rect = Rect::new(del_rect.x - 48.0, row.y + 4.0, 42.0, 24.0);
        let mw = c.measure_text(&meta, 11.0, FontWeight::Regular);
        c.draw_text(
            &meta,
            open_rect.x - mw - 12.0,
            row.y + 10.0,
            11.0,
            FontWeight::Regular,
            pal.muted,
        );

        let open_h = hover.is_some_and(|(hx, hy)| open_rect.contains(hx, hy));
        c.fill_round_rect(open_rect, 6.0, if open_h { pal.lit } else { pal.panel });
        c.draw_text_centered(
            "Open",
            open_rect,
            10.5,
            FontWeight::Medium,
            if open_h { pal.on_lit } else { pal.text },
        );
        layout.hits.push(HitZone {
            rect: open_rect,
            action: UiAction::OpenClip(idx),
        });

        let del_h = hover.is_some_and(|(hx, hy)| del_rect.contains(hx, hy));
        c.fill_round_rect(del_rect, 6.0, if del_h { pal.red } else { pal.panel });
        c.draw_text_centered(
            "×",
            del_rect,
            12.0,
            FontWeight::SemiBold,
            if del_h {
                karec_core::Color::rgb(255, 255, 255)
            } else {
                pal.muted
            },
        );
        layout.hits.push(HitZone {
            rect: del_rect,
            action: UiAction::DeleteClip(idx),
        });

        cy += row_h + 6.0;
    }
}

fn draw_shortcuts_modal(
    c: &mut Canvas<'_>,
    layout: &mut FrameLayout,
    pal: &Palette,
    w: f32,
    h: f32,
    hover: Option<(f32, f32)>,
) {
    c.fill_rect(Rect::new(0.0, 0.0, w, h), pal.scrim);
    let mw = (w - 64.0).min(460.0);
    let mh = 376.0;
    let card = Rect::new((w - mw) * 0.5, (h - mh) * 0.5, mw, mh);

    // Subtle drop shadow
    c.fill_round_rect(
        Rect::new(card.x, card.y + 8.0, card.w, card.h),
        RADIUS_PANEL,
        pal.shadow,
    );
    c.fill_round_rect(card, RADIUS_PANEL, pal.panel);
    c.stroke_round_rect(card, RADIUS_PANEL, 1.0, pal.line_strong);

    // Signature #E8262D left accent bar on modal heading
    c.fill_round_rect(
        Rect::new(card.x + 20.0, card.y + 20.0, 3.0, 20.0),
        1.5,
        pal.red,
    );
    c.draw_text(
        "Keyboard Shortcuts",
        card.x + 32.0,
        card.y + 21.0,
        15.5,
        FontWeight::SemiBold,
        pal.text,
    );

    let close_rect = Rect::new(card.x + card.w - 48.0, card.y + 16.0, 28.0, 28.0);
    draw_icon_btn(
        c,
        layout,
        close_rect,
        HeaderIcon::Close,
        UiAction::ToggleShortcuts,
        pal,
        hover,
    );

    let mut ry = card.y + 60.0;
    for s in SHORTCUTS {
        let cap_w = (c.measure_text(s.key, 11.5, FontWeight::SemiBold) + 18.0).max(58.0);
        let cap = Rect::new(card.x + 20.0, ry, cap_w, 26.0);
        c.fill_round_rect(cap, RADIUS_FIELD, pal.surface);
        c.stroke_round_rect(cap, RADIUS_FIELD, 1.0, pal.line_strong);
        c.draw_text_centered(s.key, cap, 11.5, FontWeight::SemiBold, pal.text);

        c.draw_text(
            s.description,
            card.x + 96.0,
            ry + 6.0,
            12.0,
            FontWeight::Regular,
            pal.text,
        );

        let gw = c.measure_text(s.global, 11.0, FontWeight::Medium);
        c.draw_text(
            s.global,
            card.x + card.w - 20.0 - gw,
            ry + 7.0,
            11.0,
            FontWeight::Medium,
            pal.muted,
        );
        ry += 36.0;
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Renders the Karec UI offscreen at 2× HiDPI and writes a crisp PNG file.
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
