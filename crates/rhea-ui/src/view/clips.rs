//! The Clips tab: replay and recording controls above the list of saved clips.

use std::sync::Arc;

use rhea_core::settings::format_mbps;
use rhea_core::{
    Field, HotkeySlot, RecentClip, RecorderMode, Thumbnail, UiAction, format_bytes,
    format_clock_mmss, format_duration,
};
use tiny_skia::Pixmap;

use super::{
    BODY, Button, ButtonLook, Dot, GROUP_CONTENT, GROUP_PANEL, PAD, Painter, SMALL, short_length,
};
use crate::draw::Rect;
use crate::icons::Icon;
use crate::text::FontWeight::{Medium, Regular, SemiBold};
use crate::ui::{AudioSource, EditTarget, Preview, Target, ready_seconds};

const ROW_H: f32 = 68.0;
const LIST_HEAD_H: f32 = 42.0;
const BLOCKS: u32 = 30;
const TRASH: &str = if cfg!(windows) {
    "the Recycle Bin"
} else {
    "the trash"
};

impl Painter<'_, '_> {
    pub(super) fn clips_tab(&mut self, top: f32) {
        let armed = self.st.mode == RecorderMode::Armed;
        let deck_h = if armed { 224.0 } else { 156.0 };
        let list_top = top + deck_h + LIST_HEAD_H;
        self.clip_list(Rect::new(
            0.0,
            list_top,
            self.w,
            (self.h - list_top).max(0.0),
        ));
        self.list_head(top + deck_h);
        self.deck(Rect::new(0.0, top, self.w, deck_h), armed);
    }

    fn hotkey(&self, slot: HotkeySlot) -> Option<String> {
        self.st.config.hotkeys.get(slot).map(|b| b.format_label())
    }

    fn deck(&mut self, area: Rect, armed: bool) {
        let (pal, st) = (self.pal, self.st);
        self.group = GROUP_PANEL;
        self.c.fill_rect(area, pal.panel);
        self.c
            .fill_rect(Rect::new(0.0, area.bottom() - 1.0, self.w, 1.0), pal.line);
        self.zone(area, Target::Blank, false);

        let recording = matches!(st.mode, RecorderMode::Recording | RecorderMode::Flushing);
        let ready = ready_seconds(st);
        let length = st.config.replay_seconds;
        let selected = self.ui.selected_seconds(st);
        let mut y = area.y + 16.0;

        let (big, sub) = if recording {
            (
                format_clock_mmss(st.stats.recording_elapsed_secs),
                format!(
                    "recording, {} so far",
                    format_bytes(st.stats.recording_bytes)
                ),
            )
        } else if armed {
            let sub = if ready < length {
                format!("of {} ready to save", short_length(length))
            } else {
                "ready to save".into()
            };
            (short_length(ready), sub)
        } else {
            ("Replay is off".into(), String::new())
        };
        self.text(&big, PAD, y + 21.0, 30.0, SemiBold, pal.text);
        let sub_x = PAD + self.width(&big, 30.0, SemiBold) + 10.0;
        self.text(&sub, sub_x, y + 27.0, BODY, Regular, pal.muted);

        let label = "Instant replay";
        let label_w = self.width(label, BODY, Medium);
        let on = armed || (recording && st.replay_on);
        let switch = Rect::new(
            self.w - PAD - 36.0 - 9.0 - label_w,
            y + 6.0,
            label_w + 45.0,
            26.0,
        );
        let ink = if recording { pal.faint } else { pal.text };
        self.text(label, switch.x, switch.center_y(), BODY, Medium, ink);
        self.switch_track(self.w - PAD - 36.0, switch.center_y(), on, !recording);
        if recording {
            if self.hot(switch) && st.replay_on {
                self.tip = Some((switch, "Replay keeps going while you record".into()));
            }
        } else {
            let target = Target::Act(UiAction::ToggleArm);
            self.focus_ring(switch, 6.0, &target);
            self.zone(switch, target, true);
        }
        y += 38.0;

        if armed {
            y += 12.0;
            self.replay_bar(
                Rect::new(PAD, y, self.w - PAD * 2.0, 36.0),
                ready,
                selected.unwrap_or(length).min(ready),
            );
            y += 36.0 + 13.0;
            let ago = format!("{} ago", short_length(length));
            self.text(&ago, PAD, y, 12.0, Regular, pal.muted);
            let middle = match selected {
                Some(s) => format!("Saving the last {}", short_length(s)),
                None => "Drag to save less".into(),
            };
            let mid_x = (self.w - self.width(&middle, 12.0, Regular)) * 0.5;
            self.text(&middle, mid_x, y, 12.0, Regular, pal.muted);
            let now_x = self.w - PAD - self.width("Now", 12.0, Regular);
            self.text("Now", now_x, y, 12.0, Regular, pal.muted);
            y += 8.0;
        }
        y += 12.0;

        let mut x = PAD;
        if armed {
            let label = format!("Save last {}", short_length(selected.unwrap_or(ready)));
            let button = Button {
                icon: Some(Icon::Replay),
                keys: self
                    .hotkey(HotkeySlot::SaveReplay)
                    .filter(|_| selected.is_none()),
                enabled: ready > 0,
                ..Button::new(&label, ButtonLook::Primary)
            };
            let target = Target::Act(UiAction::SaveReplay(selected));
            x = self.button(x, y, &button, target).right() + 8.0;
        } else if !recording {
            let button = Button {
                keys: self.hotkey(HotkeySlot::ToggleArm),
                ..Button::new("Turn on replay", ButtonLook::Primary)
            };
            let target = Target::Act(UiAction::ToggleArm);
            x = self.button(x, y, &button, target).right() + 8.0;
        }
        let (label, dot) = if recording {
            ("Stop recording", Dot::Stop)
        } else {
            ("Record", Dot::Hollow)
        };
        let record = Button {
            dot: Some(dot),
            keys: self.hotkey(HotkeySlot::ToggleRecord),
            ..Button::new(label, ButtonLook::Normal)
        };
        self.button(x, y, &record, Target::Act(UiAction::ToggleRecord));

        let mut right = self.w - PAD + 4.0;
        for source in [AudioSource::Mic, AudioSource::Desktop] {
            right = self.mute_toggle(right, y, source) - 2.0;
        }
        y += 40.0 + 12.0;

        self.spec_line(y + 11.0);
    }

    fn replay_bar(&mut self, bar: Rect, ready: u32, selected: u32) {
        let pal = self.pal;
        let length = self.st.config.replay_seconds.max(1);
        let blocks = |secs: u32| (secs * BLOCKS + length / 2) / length;
        let (filled, lit) = (blocks(ready), blocks(selected).max(u32::from(ready > 0)));
        let gap = 4.0;
        let block_w = (bar.w - gap * (BLOCKS - 1) as f32) / BLOCKS as f32;
        for i in 0..BLOCKS {
            let age = BLOCKS - 1 - i;
            let h = if age % 4 == 1 { 28.0 } else { 18.0 };
            let color = if age == 0 && ready > 0 {
                pal.red
            } else if age < lit {
                pal.lit
            } else if age < filled {
                pal.faint
            } else {
                pal.surface_2
            };
            let x = bar.x + i as f32 * (block_w + gap);
            self.c.fill_round_rect(
                Rect::new(x, bar.center_y() - h * 0.5, block_w, h),
                3.0,
                color,
            );
        }
        if ready > 0 {
            let x = bar.x + (1.0 - selected as f32 / length as f32) * bar.w - 2.0;
            self.c
                .fill_round_rect(Rect::new(x - 1.5, bar.y, 3.0, bar.h), 1.5, pal.text);
            let knob = Rect::new(x - 5.5, bar.center_y() - 7.0, 11.0, 14.0);
            self.c.fill_round_rect(knob, 4.0, pal.text);
            self.c.stroke_round_rect(knob, 4.0, 1.0, pal.panel);
            self.ui.replay_bar = Some(bar);
            self.focus_ring(bar, 6.0, &Target::ReplayBar);
            self.zone(
                Rect::new(bar.x - 8.0, bar.y, bar.w + 16.0, bar.h),
                Target::ReplayBar,
                true,
            );
        }
    }

    /// Draws a mute button ending at `right` and returns where it starts.
    fn mute_toggle(&mut self, right: f32, y: f32, source: AudioSource) -> f32 {
        let (pal, st) = (self.pal, self.st);
        let (on, name, level, icons, action) = match source {
            AudioSource::Desktop => (
                st.config.desktop_audio_enabled,
                "Desktop",
                st.stats.desktop_level,
                (Icon::Speaker, Icon::SpeakerOff),
                UiAction::ToggleDesktopAudio,
            ),
            AudioSource::Mic => (
                st.config.mic_enabled,
                "Mic",
                st.stats.mic_level,
                (Icon::Mic, Icon::MicOff),
                UiAction::ToggleMicAudio,
            ),
        };
        let label = if on {
            name.to_string()
        } else {
            format!("{name} off")
        };
        let text_w = self.width(&label, BODY, Regular);
        let w = 11.0 + 16.0 + 7.0 + text_w + 7.0 + 34.0 + 11.0;
        let rect = Rect::new(right - w, y, w, 40.0);
        let hot = self.hot(rect);
        if hot {
            self.c.fill_round_rect(rect, 10.0, pal.surface);
            let verb = if on { "Mute" } else { "Unmute" };
            let mut tip = match source {
                AudioSource::Desktop => format!("{verb} desktop sound"),
                AudioSource::Mic => format!("{verb} your mic"),
            };
            if source == AudioSource::Mic
                && let Some(keys) = self.hotkey(HotkeySlot::ToggleMic)
            {
                tip = format!("{tip} ({keys})");
            }
            self.tip = Some((rect, tip));
        }
        let ink = if on { pal.text } else { pal.muted };
        let cy = rect.center_y();
        let icon = if on { icons.0 } else { icons.1 };
        self.c.icon(icon, rect.x + 11.0, cy - 8.0, 16.0, ink);
        self.text(&label, rect.x + 34.0, cy, BODY, Regular, ink);
        let meter = Rect::new(rect.right() - 45.0, cy - 2.0, 34.0, 4.0);
        self.level_meter(meter, if on { level } else { 0.0 });
        let target = Target::Act(action);
        self.focus_ring(rect, 10.0, &target);
        self.zone(rect, target, true);
        rect.x
    }

    pub(super) fn level_meter(&mut self, rect: Rect, level: f32) {
        self.c
            .fill_round_rect(rect, rect.h * 0.5, self.pal.surface_2);
        // Loudness is perceived logarithmically: -48 dB is empty, 0 dB is full.
        let shown = if level > 0.0 {
            (1.0 + 20.0 * level.log10() / 48.0).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if shown > 0.02 {
            let w = (rect.w * shown).max(rect.h);
            self.c
                .fill_round_rect(Rect { w, ..rect }, rect.h * 0.5, self.pal.text);
        }
    }

    fn spec_line(&mut self, cy: f32) {
        let (pal, st) = (self.pal, self.st);
        let screen = st.live_screen();
        let height = st.config.resolution.resolve(screen.width, screen.height).1;
        let items = [
            (format!("{height}p"), Target::JumpToField(Field::Resolution)),
            (
                format!("{} fps", st.config.fps),
                Target::JumpToField(Field::Fps),
            ),
            (
                format!("{} Mbps", format_mbps(st.config.bitrate_kbps)),
                Target::JumpToField(Field::Bitrate),
            ),
            (st.config.codec.label().to_string(), Target::JumpToCodec),
        ];
        let mut x = PAD - 6.0;
        for (label, target) in items {
            let w = self.width(&label, SMALL, Medium) + 12.0;
            let rect = Rect::new(x, cy - 11.0, w, 22.0);
            if self.hot(rect) {
                self.c.fill_round_rect(rect, 5.0, pal.surface_2);
                self.tip = Some((rect, "Change in Settings".into()));
            }
            self.text(&label, x + 6.0, cy, SMALL, Medium, pal.text);
            self.c
                .fill_rect(Rect::new(x + 6.0, cy + 9.0, w - 12.0, 1.0), pal.line_strong);
            self.focus_ring(rect, 5.0, &target);
            self.zone(rect, target, true);
            x += w + 4.0;
        }
        let status = match (st.mode, st.stats.dropped_frames) {
            (RecorderMode::Idle, _) => "Not capturing".to_string(),
            (_, 1) => "1 dropped frame".into(),
            (_, n) => format!("{n} dropped frames"),
        };
        let w = self.width(&status, SMALL, Regular);
        self.text(&status, self.w - PAD - w, cy, SMALL, Regular, pal.muted);
    }

    fn list_head(&mut self, y: f32) {
        let pal = self.pal;
        self.group = GROUP_PANEL;
        let area = Rect::new(0.0, y, self.w, LIST_HEAD_H);
        self.c.fill_rect(area, pal.bg);
        self.zone(area, Target::Blank, false);
        let cy = y + 22.0;
        self.text("Clips", PAD, cy, BODY, SemiBold, pal.text);
        let library = &self.st.library;
        if library.total_count > 0 {
            let x = PAD + self.width("Clips", BODY, SemiBold) + 8.0;
            let total = format!(
                "{}, {}",
                library.total_count,
                format_bytes(library.total_bytes)
            );
            self.text(&total, x, cy, BODY, Regular, pal.muted);
        }
        let button = Button {
            icon: Some(Icon::Folder),
            ..Button::small("Open folder", ButtonLook::Quiet)
        };
        let x = self.w - PAD + 4.0 - self.button_width(&button);
        self.button(
            x,
            cy - 15.0,
            &button,
            Target::Act(UiAction::OpenClipsFolder),
        );
    }

    fn clip_list(&mut self, view: Rect) {
        self.group = GROUP_CONTENT;
        let clips = &self.st.library.clips;
        if clips.is_empty() {
            self.empty_list(view);
            return;
        }
        let hidden = self.st.library.total_count.saturating_sub(clips.len());
        let extra = if hidden > 0 { 40.0 } else { 0.0 };
        let scroll = self.begin_scroll(view, clips.len() as f32 * ROW_H + 10.0 + extra);
        for (i, clip) in clips.iter().enumerate() {
            let row = Rect::new(
                PAD - 8.0,
                view.y + i as f32 * ROW_H - scroll,
                self.w - PAD * 2.0 + 16.0,
                ROW_H,
            );
            if row.bottom() < view.y - ROW_H * 2.0 || row.y > view.bottom() + ROW_H * 2.0 {
                continue;
            }
            match &self.st.pending_delete {
                Some(gone) if gone.path == clip.path => self.deleted_row(row, &gone.title),
                _ => self.clip_row(row, clip),
            }
        }
        if hidden > 0 {
            let y = view.y + clips.len() as f32 * ROW_H - scroll + 18.0;
            let text = format!("{hidden} older clips are in the folder.");
            self.text(&text, PAD, y, SMALL, Regular, self.pal.muted);
        }
        self.end_scroll();
    }

    fn empty_list(&mut self, view: Rect) {
        let pal = self.pal;
        let hint = match self.hotkey(HotkeySlot::SaveReplay) {
            Some(keys) => format!("Press {keys} in a game to save what just happened."),
            None => "Save the replay to keep what just happened.".into(),
        };
        let cy = view.y + view.h * 0.4;
        for (text, dy, size, weight, color) in [
            ("No clips yet", -10.0, 14.0, SemiBold, pal.text),
            (hint.as_str(), 12.0, BODY, Regular, pal.muted),
        ] {
            let x = (self.w - self.width(text, size, weight)) * 0.5;
            self.text(text, x, cy + dy, size, weight, color);
        }
    }

    fn deleted_row(&mut self, row: Rect, title: &str) {
        let button = Button::small("Undo", ButtonLook::Normal);
        let w = self.button_width(&button);
        let text = format!("Moved “{title}” to {TRASH}");
        let text = self
            .c
            .fit_text_ellipsis(&text, row.w - w - 40.0, BODY, Regular);
        let cy = row.center_y();
        self.text(&text, row.x + 8.0, cy, BODY, Regular, self.pal.muted);
        self.button(
            row.right() - 8.0 - w,
            cy - 15.0,
            &button,
            Target::Act(UiAction::UndoDelete),
        );
    }

    fn clip_row(&mut self, row: Rect, clip: &RecentClip) {
        let (pal, st) = (self.pal, self.st);
        let fresh = st.just_saved.as_ref() == Some(&clip.path);
        let card = Rect::new(row.x, row.y + 1.0, row.w, row.h - 2.0);
        if fresh || self.hot(row) {
            self.c.fill_round_rect(card, 10.0, pal.panel);
        }
        if fresh {
            self.c.stroke_round_rect(card, 10.0, 1.0, pal.line_strong);
        }
        let cy = row.center_y();
        self.clip_preview(Rect::new(row.x + 8.0, cy - 27.0, 96.0, 54.0), clip);

        let copied = st.just_copied.as_ref() == Some(&clip.path);
        let copy = Button {
            icon: Some(if copied { Icon::Check } else { Icon::Copy }),
            tip: Some("Copy the file, then paste it into a chat"),
            ..Button::small(if copied { "Copied" } else { "Copy" }, ButtonLook::Normal)
        };
        let copy_w = self
            .button_width(&Button {
                label: "Copied",
                ..copy.clone()
            })
            .ceil();
        let mut x = row.right() - 8.0 - 30.0;
        let y = cy - 15.0;
        self.icon_button(
            x,
            y,
            Icon::Trash,
            "Delete",
            Target::Act(UiAction::DeleteClip(clip.path.clone())),
            true,
        );
        x -= 32.0;
        self.icon_button(
            x,
            y,
            Icon::Folder,
            "Show in folder",
            Target::Act(UiAction::RevealClip(clip.path.clone())),
            false,
        );
        x -= 32.0;
        self.icon_button(
            x,
            y,
            Icon::Pencil,
            "Rename",
            Target::StartRename(clip.path.clone()),
            false,
        );
        x -= 4.0 + copy_w;
        self.button_in(
            Rect::new(x, y, copy_w, 30.0),
            &copy,
            Target::Act(UiAction::CopyClip(clip.path.clone())),
        );

        let left = row.x + 8.0 + 96.0 + 12.0;
        let room = x - 14.0 - left;
        self.clip_title(left, cy, room, clip, fresh);
    }

    fn clip_title(&mut self, left: f32, cy: f32, room: f32, clip: &RecentClip, fresh: bool) {
        let (pal, st) = (self.pal, self.st);
        let title = clip.title(st.now_local_secs);
        if self.is_editing(&EditTarget::Rename(clip.path.clone())) {
            let field = Rect::new(left, cy - 24.0, room.min(280.0), 28.0);
            self.c.fill_round_rect(field, 6.0, pal.bg);
            self.c.stroke_round_rect(field, 6.0, 1.5, pal.text);
            let empty = self
                .ui
                .edit
                .as_ref()
                .is_some_and(|e| e.text.text().is_empty());
            if empty {
                self.text(
                    "Name this clip",
                    field.x + 9.0,
                    field.center_y(),
                    BODY,
                    Regular,
                    pal.muted,
                );
            }
            self.edit_text(
                Rect::new(field.x + 8.0, field.y, field.w - 16.0, field.h),
                BODY,
                Regular,
                false,
            );
            self.zone(field, Target::RenameField(clip.path.clone()), true);
        } else {
            let shown = self.c.fit_text_ellipsis(&title, room, 13.5, Medium);
            let w = self.width(&shown, 13.5, Medium);
            let rect = Rect::new(left - 4.0, cy - 21.0, w + 8.0, 22.0);
            self.text(&shown, left, cy - 10.0, 13.5, Medium, pal.text);
            if self.hot(rect) {
                self.c
                    .fill_rect(Rect::new(left, cy - 1.0, w, 1.0), pal.faint);
                self.tip = Some((rect, "Rename".into()));
            }
            self.zone(rect, Target::StartRename(clip.path.clone()), false);
        }

        let mut parts = Vec::new();
        match (fresh, clip.is_recording()) {
            (true, true) => parts.push("Recording just saved".to_string()),
            (true, false) => parts.push("Just saved".into()),
            (false, true) => parts.push("Recording".into()),
            (false, false) => {}
        }
        if clip.custom_name().is_some() {
            parts.push(rhea_core::clock::friendly_time(
                clip.modified_local_secs,
                st.now_local_secs,
            ));
        }
        parts.push(format_bytes(clip.size_bytes));
        let sub = self
            .c
            .fit_text_ellipsis(&parts.join(", "), room, 12.0, Regular);
        self.text(&sub, left, cy + 13.0, 12.0, Regular, pal.muted);
    }

    /// Draws a clip's picture; `false` if it is damaged.
    fn preview_image(&mut self, thumb: &Arc<Thumbnail>, rect: Rect) -> bool {
        let width = (rect.w * self.c.scale).round() as u32;
        let known = |p: &Preview| Arc::ptr_eq(&p.source, thumb) && p.sprite.width() == width;
        if !self.ui.previews.iter().any(known) {
            let Some(sprite) =
                thumbnail_pixmap(thumb).and_then(|image| self.c.sprite(&image, rect, 6.0))
            else {
                return false;
            };
            self.ui.previews.push(Preview {
                source: Arc::clone(thumb),
                sprite,
                used: true,
            });
        }
        if let Some(preview) = self.ui.previews.iter_mut().find(|p| known(p)) {
            preview.used = true;
            self.c.draw_sprite(&preview.sprite, rect.x, rect.y);
        }
        true
    }

    fn clip_preview(&mut self, rect: Rect, clip: &RecentClip) {
        let pal = self.pal;
        let shown = clip
            .thumbnail
            .as_ref()
            .is_some_and(|thumb| self.preview_image(thumb, rect));
        if !shown {
            self.c.fill_round_rect(rect, 6.0, pal.surface);
            self.c
                .icon(Icon::Play, rect.x + 38.0, rect.y + 17.0, 20.0, pal.faint);
        }
        self.c.stroke_round_rect(rect, 6.0, 1.0, pal.line);
        let target = Target::Act(UiAction::OpenClip(clip.path.clone()));
        if self.hot(rect) {
            self.c
                .fill_round_rect(rect, 6.0, rhea_core::Color::rgba(0, 0, 0, 115));
            self.c.icon(
                Icon::Play,
                rect.x + 36.0,
                rect.y + 15.0,
                24.0,
                rhea_core::Color::rgb(255, 255, 255),
            );
            self.tip = Some((rect, "Play".into()));
        }
        if let Some(secs) = clip.duration_secs {
            let label = format_duration(secs);
            let w = self.width(&label, 11.0, Medium) + 8.0;
            let badge = Rect::new(rect.right() - 4.0 - w, rect.bottom() - 4.0 - 17.0, w, 17.0);
            self.c
                .fill_round_rect(badge, 3.0, rhea_core::Color::rgba(0, 0, 0, 184));
            self.text(
                &label,
                badge.x + 4.0,
                badge.center_y(),
                11.0,
                Medium,
                rhea_core::Color::rgb(255, 255, 255),
            );
        }
        self.focus_ring(rect, 6.0, &target);
        self.zone(rect, target, true);
    }
}

fn thumbnail_pixmap(thumb: &Thumbnail) -> Option<Pixmap> {
    let mut image = Pixmap::new(Thumbnail::WIDTH, Thumbnail::HEIGHT)?;
    if thumb.rgb.len() != Thumbnail::BYTES {
        return None;
    }
    for (out, rgb) in image
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(thumb.rgb.as_chunks::<3>().0)
    {
        *out = [rgb[0], rgb[1], rgb[2], 255];
    }
    Some(image)
}
