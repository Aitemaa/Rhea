//! The Settings tab: section list, setting rows, size estimates and the apply bar.

use rhea_core::settings::{
    bitrate_hint, codec_hint, format_length, format_mbps, fps_choices, fps_hint, resolution_hint,
    suggested_bitrate_kbps, tracks_hint,
};
use rhea_core::{
    ApplyGate, AudioMixMode, Field, HotkeySlot, Resolution, ThemePreference, UiAction, VideoCodec,
    WINDOW_KEYS, format_bytes,
};

use super::{
    BODY, Button, ButtonLook, GROUP_CONTENT, GROUP_FOOTER, GROUP_PANEL, PAD, Painter, SMALL,
    short_length,
};
use crate::draw::Rect;
use crate::icons::Icon;
use crate::text::FontWeight::{Medium, Regular, SemiBold};
use crate::ui::{AudioSource, EditTarget, MenuKind, Section, Target, draft_height, ready_seconds};

const NAV_W: f32 = 122.0;
const LABEL_W: f32 = 112.0;
const CONTROL_H: f32 = 34.0;
const ROW_PAD: f32 = 12.0;
const MENU_MAX_W: f32 = 360.0;

/// Lays out setting rows from top to bottom.
struct Rows {
    x: f32,
    w: f32,
    y: f32,
}

impl Rows {
    fn control_x(&self) -> f32 {
        self.x + LABEL_W
    }

    fn control_w(&self) -> f32 {
        self.w - LABEL_W
    }
}

impl Painter<'_, '_> {
    pub(super) fn settings_tab(&mut self, top: f32) {
        let costs = matches!(self.ui.section, Section::Video | Section::Replay);
        let cost_h = if costs { 39.0 } else { 0.0 };
        let apply = self.apply_text();
        let apply_h = if apply.is_some() { 54.0 } else { 0.0 };
        let view = Rect::new(
            NAV_W,
            top,
            self.w - NAV_W,
            (self.h - top - cost_h - apply_h).max(0.0),
        );

        self.group = GROUP_CONTENT;
        let content = self.ui.last_content[self.ui.section as usize];
        let scroll = self.begin_scroll(view, content);
        let mut rows = Rows {
            x: view.x + 20.0,
            w: view.w - 40.0,
            y: view.y + 6.0 - scroll,
        };
        match self.ui.section {
            Section::Video => self.video_rows(&mut rows),
            Section::Audio => self.audio_rows(&mut rows),
            Section::Replay => self.replay_rows(&mut rows),
            Section::Shortcuts => self.shortcut_rows(&mut rows),
            Section::General => self.general_rows(&mut rows),
        }
        let used = rows.y + scroll - view.y + 10.0;
        self.ui.last_content[self.ui.section as usize] = used;
        self.ui.scroll_area.content = used;
        self.end_scroll();

        self.section_list(Rect::new(0.0, top, NAV_W, self.h - top));
        if costs {
            self.cost_line(Rect::new(0.0, view.bottom(), self.w, cost_h));
        }
        if let Some(text) = apply {
            self.apply_bar(Rect::new(0.0, self.h - apply_h, self.w, apply_h), &text);
        }
    }

    fn section_list(&mut self, area: Rect) {
        let pal = self.pal;
        self.group = GROUP_PANEL;
        self.c.fill_rect(area, pal.panel);
        self.c
            .fill_rect(Rect::new(area.right() - 1.0, area.y, 1.0, area.h), pal.line);
        self.zone(area, Target::Blank, false);
        let mut y = area.y + 12.0;
        for section in Section::ALL {
            let rect = Rect::new(8.0, y, NAV_W - 17.0, 34.0);
            let current = self.ui.section == section;
            if current {
                self.c.fill_round_rect(rect, 7.0, pal.surface_2);
            }
            let ink = if current || self.hot(rect) {
                pal.text
            } else {
                pal.muted
            };
            self.text(section.label(), 18.0, rect.center_y(), BODY, Medium, ink);
            let target = Target::Section(section);
            self.focus_ring(rect, 7.0, &target);
            self.zone(rect, target, true);
            y += 36.0;
        }
    }

    fn row_label(&mut self, rows: &Rows, label: &str) {
        self.text(
            label,
            rows.x,
            rows.y + ROW_PAD + CONTROL_H * 0.5,
            BODY,
            Medium,
            self.pal.text,
        );
    }

    fn row_line(&mut self, rows: &mut Rows) {
        rows.y += ROW_PAD;
        self.c
            .fill_rect(Rect::new(rows.x, rows.y - 1.0, rows.w, 1.0), self.pal.line);
    }

    /// A hint below the control; `warn` hints explain why a value was changed.
    fn hint(&mut self, rows: &mut Rows, text: &str, warn: bool) {
        let color = if warn { self.pal.amber } else { self.pal.muted };
        rows.y += 5.0;
        rows.y += self.paragraph(
            text,
            rows.control_x(),
            rows.y,
            rows.control_w(),
            SMALL,
            color,
        );
    }

    fn field_hint(&mut self, rows: &mut Rows, field: Field, text: &str) {
        match self.ui.note.clone() {
            Some((noted, note)) if noted == field => self.hint(rows, &note, true),
            _ => self.hint(rows, text, false),
        }
    }

    fn number_field(&mut self, x: f32, y: f32, field: Field, value: &str, unit: &str) -> Rect {
        const BUTTON_W: f32 = 28.0;
        const TEXT_W: f32 = 62.0;
        let pal = self.pal;
        let unit_w = self.width(unit, BODY, Regular).max(24.0);
        let rect = Rect::new(
            x,
            y,
            BUTTON_W * 2.0 + TEXT_W + 6.0 + unit_w + 4.0,
            CONTROL_H,
        );
        let editing = self.is_editing(&EditTarget::Field(field));
        self.c.fill_round_rect(rect, 8.0, pal.bg);
        let (border, width) = if editing {
            (pal.text, 2.0)
        } else if self.hot(rect) {
            (pal.faint, 1.0)
        } else {
            (pal.line_strong, 1.0)
        };
        self.c.stroke_round_rect(rect, 8.0, width, border);

        let target = Target::Field(field);
        self.zone(rect, target.clone(), true);
        let cy = rect.center_y();
        for (by, bx) in [(-1, rect.x), (1, rect.right() - BUTTON_W)] {
            let b = Rect::new(bx, rect.y, BUTTON_W, rect.h);
            let ink = if self.hot(b) { pal.text } else { pal.muted };
            let mid = b.x + b.w * 0.5;
            self.c.stroke_line(mid - 4.0, cy, mid + 4.0, cy, 1.4, ink);
            if by > 0 {
                self.c.stroke_line(mid, cy - 4.0, mid, cy + 4.0, 1.4, ink);
            }
            self.zone(b, Target::Step(field, by), false);
        }

        let text = Rect::new(rect.x + BUTTON_W, rect.y, TEXT_W, rect.h);
        if editing {
            self.edit_text(text, 14.0, Medium, true);
        } else {
            let w = self.width(value, 14.0, Medium);
            self.text(value, text.right() - w, cy, 14.0, Medium, pal.text);
        }
        self.text(unit, text.right() + 6.0, cy, BODY, Regular, pal.muted);
        self.focus_ring(rect, 8.0, &target);
        rect
    }

    /// Quick picks after a number field, as many as fit.
    fn chips(&mut self, rows: &Rows, start_x: f32, chips: &[(String, bool, bool, UiAction)]) {
        let pal = self.pal;
        let mut x = start_x;
        let y = rows.y + ROW_PAD + 2.0;
        for (label, current, outlined, action) in chips {
            let w = (self.width(label, BODY, Medium) + 18.0).max(38.0);
            if x + w > rows.x + rows.w {
                break;
            }
            let rect = Rect::new(x, y, w, 30.0);
            let hot = self.hot(rect);
            if *current {
                self.c.fill_round_rect(rect, 8.0, pal.surface_2);
            } else if hot {
                self.c.fill_round_rect(rect, 8.0, pal.surface);
            }
            if *outlined {
                self.c.stroke_round_rect(rect, 8.0, 1.0, pal.line_strong);
            }
            let ink = if *current || hot { pal.text } else { pal.muted };
            let text_x = x + (w - self.width(label, BODY, Medium)) * 0.5;
            self.text(label, text_x, rect.center_y(), BODY, Medium, ink);
            let target = Target::Act(action.clone());
            self.focus_ring(rect, 8.0, &target);
            self.zone(rect, target, true);
            x += w + 5.0;
        }
    }

    fn number_row(
        &mut self,
        rows: &mut Rows,
        label: &str,
        (field, value, unit): (Field, &str, &str),
        chips: &[(String, bool, bool, UiAction)],
        hint: &str,
    ) {
        self.row_label(rows, label);
        let y = rows.y + ROW_PAD;
        let box_ = self.number_field(rows.control_x(), y, field, value, unit);
        self.chips(rows, box_.right() + 8.0, chips);
        rows.y += ROW_PAD + CONTROL_H;
        self.field_hint(rows, field, hint);
        self.row_line(rows);
    }

    /// Connected buttons of which exactly one is chosen. Returns the right edge.
    fn segments(&mut self, x: f32, y: f32, items: &[(&str, bool, bool, UiAction)]) -> f32 {
        let pal = self.pal;
        let widths: Vec<f32> = items
            .iter()
            .map(|(label, ..)| self.width(label, BODY, Medium) + 26.0)
            .collect();
        let total = widths.iter().sum::<f32>() + 6.0;
        let frame = Rect::new(x, y, total, CONTROL_H);
        self.c.fill_round_rect(frame, 8.0, pal.bg);
        self.c.stroke_round_rect(frame, 8.0, 1.0, pal.line_strong);
        let mut sx = x + 3.0;
        for ((label, current, enabled, action), w) in items.iter().zip(widths) {
            let rect = Rect::new(sx, y + 3.0, w, CONTROL_H - 6.0);
            if *current {
                self.c.fill_round_rect(rect, 6.0, pal.surface_2);
            }
            let ink = if !enabled {
                pal.faint
            } else if *current || self.hot(rect) {
                pal.text
            } else {
                pal.muted
            };
            self.text(label, sx + 13.0, rect.center_y(), BODY, Medium, ink);
            if *enabled {
                let target = Target::Act(action.clone());
                self.focus_ring(rect, 6.0, &target);
                self.zone(rect, target, true);
            }
            sx += w;
        }
        frame.right()
    }

    fn switch_control(&mut self, x: f32, y: f32, on: bool, action: UiAction) {
        let rect = Rect::new(x, y + 4.0, 36.0 + 9.0 + 24.0, 26.0);
        self.switch_track(x, rect.center_y(), on, true);
        let label = if on { "On" } else { "Off" };
        self.text(
            label,
            x + 45.0,
            rect.center_y(),
            BODY,
            Medium,
            self.pal.text,
        );
        let target = Target::Act(action);
        self.focus_ring(rect, 6.0, &target);
        self.zone(rect, target, true);
    }

    fn menu_button(&mut self, x: f32, y: f32, w: f32, label: &str, kind: MenuKind) {
        let pal = self.pal;
        let rect = Rect::new(x, y, w.min(MENU_MAX_W), CONTROL_H);
        let open = self.ui.menu.is_some_and(|m| m.kind == kind);
        self.c.fill_round_rect(rect, 8.0, pal.bg);
        let border = if open || self.hot(rect) {
            pal.faint
        } else {
            pal.line_strong
        };
        self.c.stroke_round_rect(rect, 8.0, 1.0, border);
        let label = self
            .c
            .fit_text_ellipsis(label, rect.w - 44.0, BODY, Regular);
        let cy = rect.center_y();
        self.text(&label, x + 11.0, cy, BODY, Regular, pal.text);
        self.c.icon(
            Icon::ChevronDown,
            rect.right() - 27.0,
            cy - 8.0,
            16.0,
            pal.text,
        );
        let target = Target::Menu(kind);
        self.focus_ring(rect, 8.0, &target);
        self.zone(rect, target, true);
    }

    fn video_rows(&mut self, rows: &mut Rows) {
        let st = self.st;
        let draft = &st.draft;
        let screen = st.draft_screen();
        let (width, height) = draft.resolution.resolve(screen.width, screen.height);
        let suggested = suggested_bitrate_kbps(width, height, draft.fps, draft.codec);

        let pick = |kbps: u32, label: String, outlined: bool| {
            (
                label,
                draft.bitrate_kbps == kbps,
                outlined,
                UiAction::SetBitrateKbps(kbps),
            )
        };
        let mut chips = vec![pick(
            suggested,
            format!("Suggested {}", format_mbps(suggested)),
            true,
        )];
        for mbps in [12, 20, 50] {
            if mbps * 1_000 != suggested {
                chips.push(pick(mbps * 1_000, mbps.to_string(), false));
            }
        }
        self.number_row(
            rows,
            "Bitrate",
            (Field::Bitrate, &format_mbps(draft.bitrate_kbps), "Mbps"),
            &chips,
            &bitrate_hint(
                draft.bitrate_kbps,
                height,
                draft.fps,
                draft.codec,
                suggested,
            ),
        );

        let native = screen.height & !1;
        let mut chips = vec![(
            "Native".to_string(),
            height == native,
            false,
            UiAction::SetResolution(Resolution::Native),
        )];
        for h in [1080, 720] {
            if h < native {
                chips.push((
                    h.to_string(),
                    height == h,
                    false,
                    UiAction::SetResolution(Resolution::Height(h)),
                ));
            }
        }
        self.number_row(
            rows,
            "Resolution",
            (Field::Resolution, &draft_height(st).to_string(), "p"),
            &chips,
            &resolution_hint(draft.resolution, screen),
        );

        let chips: Vec<_> = fps_choices(screen.hz)
            .into_iter()
            .map(|fps| {
                (
                    fps.to_string(),
                    draft.fps == fps,
                    false,
                    UiAction::SetFps(fps),
                )
            })
            .collect();
        self.number_row(
            rows,
            "Frame rate",
            (Field::Fps, &draft.fps.to_string(), "fps"),
            &chips,
            &fps_hint(draft.fps, screen.hz),
        );

        self.row_label(rows, "Codec");
        let known = !st.probe.encoders.is_empty();
        let missing: Vec<&str> = VideoCodec::ALL
            .into_iter()
            .filter(|c| known && !st.codec_available(*c))
            .map(VideoCodec::label)
            .collect();
        let items = VideoCodec::ALL.map(|c| {
            (
                c.label(),
                draft.codec == c,
                !missing.contains(&c.label()),
                UiAction::SetCodec(c),
            )
        });
        let y = rows.y + ROW_PAD;
        let right = self.segments(rows.control_x(), y, &items);
        if !missing.is_empty() {
            let text = format!("No {} on this card", missing.join(" or "));
            let room = rows.x + rows.w - right - 12.0;
            let text = self.c.fit_text_ellipsis(&text, room, BODY, Regular);
            self.text(
                &text,
                right + 12.0,
                y + CONTROL_H * 0.5,
                BODY,
                Regular,
                self.pal.muted,
            );
        }
        rows.y += ROW_PAD + CONTROL_H;
        self.hint(rows, codec_hint(draft.codec), false);
        self.row_line(rows);

        for (label, text, kind) in [
            (
                "Display",
                st.display_label(draft.display_id.as_deref()),
                MenuKind::Display,
            ),
            (
                "Graphics card",
                st.gpu_label(&draft.gpu_preference),
                MenuKind::Gpu,
            ),
        ] {
            self.row_label(rows, label);
            let y = rows.y + ROW_PAD;
            self.menu_button(rows.control_x(), y, rows.control_w(), &text, kind);
            rows.y += ROW_PAD + CONTROL_H;
            if kind == MenuKind::Display {
                self.row_line(rows);
            } else {
                rows.y += ROW_PAD;
            }
        }
    }

    fn audio_rows(&mut self, rows: &mut Rows) {
        let st = self.st;
        if st.probe.platform.starts_with("linux") {
            rows.y += ROW_PAD;
            let text = "On Linux, Rhea records video without sound for now. These settings are used on Windows.";
            rows.y += self.paragraph(text, rows.x, rows.y, rows.w, SMALL, self.pal.amber);
        }
        let live = st.mode.is_active();
        for (label, source, on, device, volume, level, toggle, kind, field) in [
            (
                "Desktop",
                AudioSource::Desktop,
                st.config.desktop_audio_enabled,
                st.desktop_audio_device_label(),
                st.config.desktop_volume_pct,
                st.stats.desktop_level,
                UiAction::ToggleDesktopAudio,
                MenuKind::DesktopDevice,
                Field::DesktopVolume,
            ),
            (
                "Microphone",
                AudioSource::Mic,
                st.config.mic_enabled,
                st.mic_device_label(),
                st.config.mic_volume_pct,
                st.stats.mic_level,
                UiAction::ToggleMicAudio,
                MenuKind::MicDevice,
                Field::MicVolume,
            ),
        ] {
            self.row_label(rows, label);
            let x = rows.control_x();
            let mut y = rows.y + ROW_PAD;
            self.switch_control(x, y, on, toggle);
            y += CONTROL_H + 6.0;
            self.menu_button(x, y, rows.control_w(), &device, kind);
            y += CONTROL_H + 8.0;
            self.volume_row(
                Rect::new(x, y, rows.control_w().min(MENU_MAX_W), CONTROL_H),
                source,
                field,
                volume,
            );
            y += CONTROL_H + 8.0;
            let meter = Rect::new(x, y, rows.control_w().min(MENU_MAX_W), 5.0);
            self.level_meter(meter, if on { level } else { 0.0 });
            rows.y = y + 5.0;
            let hint = match (source, on, live) {
                (_, true, false) => "The bar moves while replay or a recording is on.",
                (AudioSource::Desktop, true, true) => "Everything you hear: game, chat and music.",
                (AudioSource::Mic, true, true) => {
                    "Say something: if the bar moves, your mic is being recorded."
                }
                (AudioSource::Desktop, false, _) => {
                    "Muted. Turning it back on never clears your replay."
                }
                (AudioSource::Mic, false, _) => {
                    "Muted, and the mic is released. Turning it back on never clears your replay."
                }
            };
            self.field_hint(rows, field, hint);
            self.row_line(rows);
        }

        self.row_label(rows, "Tracks");
        let mode = st.draft.audio_mix_mode;
        let items = [
            ("One mixed track", AudioMixMode::SingleMixed),
            ("Separate tracks", AudioMixMode::DualTrack),
        ]
        .map(|(label, m)| (label, mode == m, true, UiAction::SetAudioMixMode(m)));
        self.segments(rows.control_x(), rows.y + ROW_PAD, &items);
        rows.y += ROW_PAD + CONTROL_H;
        self.hint(rows, tracks_hint(mode), false);
        rows.y += ROW_PAD;
    }

    fn volume_row(&mut self, area: Rect, source: AudioSource, field: Field, volume: u8) {
        let pal = self.pal;
        let value = volume.to_string();
        let probe_w = 28.0 * 2.0 + 62.0 + 6.0 + 24.0 + 4.0;
        self.number_field(area.right() - probe_w, area.y, field, &value, "%");
        let track = Rect::new(
            area.x + 8.0,
            area.center_y() - 2.0,
            area.w - probe_w - 30.0,
            4.0,
        );
        let t = f32::from(volume) / f32::from(rhea_core::RheaConfig::MAX_AUDIO_VOLUME_PCT);
        self.c.fill_round_rect(track, 2.0, pal.line_strong);
        self.c.fill_round_rect(
            Rect {
                w: (track.w * t).max(4.0),
                ..track
            },
            2.0,
            pal.lit,
        );
        let unity = Rect::new(track.x + track.w * 0.5 - 0.5, track.y - 5.0, 1.0, 14.0);
        self.c.fill_rect(unity, pal.line_strong);
        let knob = track.x + track.w * t;
        self.c.fill_circle(knob, area.center_y(), 8.0, pal.lit);
        self.c
            .stroke_circle(knob, area.center_y(), 8.0, 1.5, pal.bg);
        self.ui.volume_tracks[source as usize] = Some(track);
        let grip = Rect::new(track.x - 8.0, area.y + 4.0, track.w + 16.0, area.h - 8.0);
        let target = Target::Volume(source);
        self.focus_ring(grip, 6.0, &target);
        self.zone(grip, target, true);
    }

    fn replay_rows(&mut self, rows: &mut Rows) {
        let st = self.st;
        let secs = st.config.replay_seconds;
        let chips = [15u32, 30, 60, 120].map(|s| {
            (
                short_length(s),
                secs == s,
                false,
                UiAction::SetReplaySeconds(s),
            )
        });
        let memory = format_bytes(st.draft.replay_memory_bytes(secs));
        self.number_row(
            rows,
            "Length",
            (Field::ReplayLength, &secs.to_string(), "sec"),
            &chips,
            &format!(
                "Keeps the last {}. Uses about {memory} of memory while replay is on.",
                format_length(secs)
            ),
        );
        for (label, on, action, hint) in [
            (
                "At launch",
                st.config.start_armed,
                UiAction::ToggleStartArmed,
                "Turn on replay as soon as Rhea starts.",
            ),
            (
                "Save sound",
                st.config.save_chime,
                UiAction::ToggleSaveChime,
                "Play a short sound when a clip is saved, so you know without leaving the game.",
            ),
        ] {
            self.switch_row(rows, label, on, action, hint);
            self.row_line(rows);
        }

        self.row_label(rows, "Save to");
        let button = Button::small("Change…", ButtonLook::Normal);
        let w = self.button_width(&button);
        let y = rows.y + ROW_PAD;
        let path = st.config.output_dir.display().to_string();
        let path = self
            .c
            .fit_text_ellipsis(&path, rows.control_w() - w - 14.0, BODY, Medium);
        self.text(
            &path,
            rows.control_x(),
            y + CONTROL_H * 0.5,
            BODY,
            Medium,
            self.pal.text,
        );
        self.button(
            rows.x + rows.w - w,
            y + 2.0,
            &button,
            Target::Act(UiAction::ChooseOutputDir),
        );
        rows.y = y + CONTROL_H + ROW_PAD;
    }

    fn switch_row(&mut self, rows: &mut Rows, label: &str, on: bool, action: UiAction, hint: &str) {
        self.row_label(rows, label);
        self.switch_control(rows.control_x(), rows.y + ROW_PAD, on, action);
        rows.y += ROW_PAD + CONTROL_H;
        self.hint(rows, hint, false);
    }

    fn shortcut_rows(&mut self, rows: &mut Rows) {
        let (pal, st) = (self.pal, self.st);
        let linux = st.probe.platform.starts_with("linux");
        rows.y += 22.0;
        let heading = if linux {
            "Quick keys"
        } else {
            "Anywhere, even in a game"
        };
        self.text(heading, rows.x, rows.y, BODY, SemiBold, pal.text);
        rows.y += 14.0;
        for slot in [
            HotkeySlot::SaveReplay,
            HotkeySlot::ToggleRecord,
            HotkeySlot::ToggleArm,
            HotkeySlot::ToggleMic,
        ] {
            let cy = rows.y + 24.0;
            self.text(slot.label(), rows.x, cy, BODY, Regular, pal.text);
            let capturing = st.recording_hotkey == Some(slot);
            let label = if capturing {
                "Press keys…".to_string()
            } else {
                self.st
                    .config
                    .hotkeys
                    .get(slot)
                    .map_or_else(|| "Not set".into(), |b| b.format_label())
            };
            let w = (self.width(&label, BODY, Medium) + 24.0).max(108.0);
            let key = Rect::new(rows.x + rows.w - w, cy - 16.0, w, 32.0);
            self.c.fill_round_rect(key, 8.0, pal.bg);
            let border = if capturing {
                pal.text
            } else if self.hot(key) {
                pal.faint
            } else {
                pal.line_strong
            };
            self.c
                .stroke_round_rect(key, 8.0, if capturing { 2.0 } else { 1.0 }, border);
            let text_x = key.x + (w - self.width(&label, BODY, Medium)) * 0.5;
            let ink = if label == "Not set" {
                pal.muted
            } else {
                pal.text
            };
            self.text(&label, text_x, cy, BODY, Medium, ink);
            let target = Target::Act(UiAction::StartHotkeyCapture(slot));
            self.focus_ring(key, 8.0, &target);
            self.zone(key, target, true);
            rows.y += 48.0;
            self.c
                .fill_rect(Rect::new(rows.x, rows.y, rows.w, 1.0), pal.line);
        }
        rows.y += 9.0;
        let reset = Button::small("Reset", ButtonLook::Quiet);
        let reset_w = self.button_width(&reset);
        self.button(
            rows.x + rows.w - reset_w,
            rows.y - 3.0,
            &reset,
            Target::Act(UiAction::ResetHotkeys),
        );
        let room = rows.w - reset_w - 12.0;
        let (text, color) = match &st.hotkey_error {
            Some(error) => (error.as_str(), pal.amber),
            None if linux => (
                "These work while this window is focused. For keys that work in games, bind “rhea save” and “rhea record” in your compositor.",
                pal.muted,
            ),
            None => (
                "Click a shortcut, then press the new keys. Backspace removes it, Esc cancels.",
                pal.muted,
            ),
        };
        let used = self.paragraph(text, rows.x, rows.y + 2.0, room, SMALL, color);
        rows.y += used.max(24.0) + 22.0;

        self.text("In this window", rows.x, rows.y, BODY, SemiBold, pal.text);
        rows.y += 16.0;
        let column = rows.w * 0.5;
        for (i, key) in WINDOW_KEYS.iter().enumerate() {
            let x = rows.x + column * (i % 2) as f32;
            let cy = rows.y + 14.0 + 28.0 * (i / 2) as f32;
            let w = (self.width(key.key, 11.0, Medium) + 14.0).max(26.0);
            let cap = Rect::new(x, cy - 10.0, w, 20.0);
            self.c.fill_round_rect(cap, 5.0, pal.surface_2);
            let text_x = x + (w - self.width(key.key, 11.0, Medium)) * 0.5;
            self.text(key.key, text_x, cy, 11.0, Medium, pal.text);
            self.text(key.description, x + 56.0, cy, BODY, Regular, pal.muted);
        }
        rows.y += 28.0 * WINDOW_KEYS.len().div_ceil(2) as f32 + ROW_PAD;
    }

    fn general_rows(&mut self, rows: &mut Rows) {
        let st = self.st;
        self.row_label(rows, "Theme");
        let items = ThemePreference::ALL
            .map(|t| (t.label(), st.config.theme == t, true, UiAction::SetTheme(t)));
        self.segments(rows.control_x(), rows.y + ROW_PAD, &items);
        rows.y += ROW_PAD + CONTROL_H;
        self.row_line(rows);

        self.switch_row(
            rows,
            "Debug mode",
            st.config.debug_mode,
            UiAction::ToggleDebugMode,
            "Writes a detailed log. Turn it on before reproducing a problem.",
        );
        self.row_line(rows);

        self.row_label(rows, "Report");
        let button = Button::small("Save report", ButtonLook::Normal);
        self.button(
            rows.control_x(),
            rows.y + ROW_PAD + 2.0,
            &button,
            Target::Act(UiAction::SaveDebugReport),
        );
        rows.y += ROW_PAD + CONTROL_H;
        self.hint(
            rows,
            "Saves a text file with your settings, hardware and recent log.",
            false,
        );
        self.row_line(rows);

        self.row_label(rows, "Version");
        let version = concat!("Rhea Reel ", env!("CARGO_PKG_VERSION"));
        self.text(
            version,
            rows.control_x(),
            rows.y + ROW_PAD + CONTROL_H * 0.5,
            BODY,
            Medium,
            self.pal.text,
        );
        rows.y += ROW_PAD * 2.0 + CONTROL_H;
    }

    fn cost_line(&mut self, area: Rect) {
        let pal = self.pal;
        self.group = GROUP_FOOTER;
        self.c.fill_rect(area, pal.panel);
        self.c
            .fill_rect(Rect::new(0.0, area.y, self.w, 1.0), pal.line);
        self.zone(area, Target::Blank, false);
        let mut x = PAD;
        let cy = area.center_y();
        for (label, value) in self.cost_items() {
            self.text(&label, x, cy, BODY, Regular, pal.muted);
            x += self.width(&label, BODY, Regular) + 4.0;
            self.text(&value, x, cy, BODY, Medium, pal.text);
            x += self.width(&value, BODY, Medium) + 22.0;
        }
    }

    fn apply_text(&self) -> Option<String> {
        let names = self.st.pending_names();
        let what = match names.as_slice() {
            [] => return None,
            [one] => (*one).to_string(),
            [one, two] => format!("{one} and {two}"),
            many => format!("{} changes", many.len()),
        };
        let several = names.len() > 2;
        Some(match self.st.apply_gate() {
            ApplyGate::AfterRecording if several => {
                format!("{what} will apply when you stop recording.")
            }
            ApplyGate::AfterRecording => {
                format!("The new {what} will apply when you stop recording.")
            }
            _ => {
                let what = if several {
                    what
                } else {
                    format!("the new {what}")
                };
                let ready = short_length(ready_seconds(self.st));
                format!("Applying {what} clears the {ready} in replay.")
            }
        })
    }

    fn apply_bar(&mut self, area: Rect, text: &str) {
        let pal = self.pal;
        self.group = GROUP_FOOTER;
        self.c.fill_rect(area, pal.surface);
        self.c
            .fill_rect(Rect::new(0.0, area.y, self.w, 1.0), pal.line);
        self.zone(area, Target::Blank, false);

        let mut buttons = vec![("Discard", ButtonLook::Normal, UiAction::DiscardPending)];
        if self.st.apply_gate() != ApplyGate::AfterRecording {
            buttons.push(("Apply", ButtonLook::Normal, UiAction::ApplyPending));
            buttons.push((
                "Save clip, then apply",
                ButtonLook::Primary,
                UiAction::SaveThenApply,
            ));
        }
        let total: f32 = buttons
            .iter()
            .map(|(label, look, _)| self.button_width(&Button::small(label, *look)) + 8.0)
            .sum();
        let mut x = self.w - PAD - total + 8.0;
        let room = x - PAD - 14.0;
        let lines = self.c.wrap_text(text, room, BODY, Regular);
        let first = area.center_y() - 9.0 * (lines.len() as f32 - 1.0);
        for (i, line) in lines.iter().enumerate() {
            let cy = first + 18.0 * i as f32;
            self.text(line, PAD, cy, BODY, Regular, pal.text);
        }
        for (label, look, action) in buttons {
            let button = Button::small(label, look);
            let y = area.center_y() - 15.0;
            x = self.button(x, y, &button, Target::Act(action)).right() + 8.0;
        }
    }
}
