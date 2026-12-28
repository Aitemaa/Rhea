//! Draws the window from [`AppState`] and [`Ui`], recording every clickable zone as it goes.
//!
//! Scrolling content is drawn first and the bars around it afterwards, so nothing needs clipping.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use rhea_core::{
    AppState, Color, Palette, RecorderMode, ThemeMode, UiAction, format_bytes, format_clock_mmss,
};
use tiny_skia::Pixmap;

use crate::draw::{Canvas, Rect};
use crate::icons::Icon;
use crate::text::FontWeight;
use crate::ui::{
    EditGeometry, EditTarget, MenuEntry, ScrollArea, Tab, Target, Ui, Zone, menu_entries,
    ready_seconds, same_control, scrollbar_thumb,
};

mod clips;
mod settings;

pub const DEFAULT_WIDTH: u32 = 716;
pub const DEFAULT_HEIGHT: u32 = 612;
pub const MIN_WIDTH: u32 = 660;
pub const MIN_HEIGHT: u32 = 560;

const GROUP_HEADER: u8 = 0;
const GROUP_PANEL: u8 = 1;
pub(crate) const GROUP_CONTENT: u8 = 2;
const GROUP_FOOTER: u8 = 3;
const GROUP_MENU: u8 = 4;

const HEADER_H: f32 = 50.0;
const PAD: f32 = 18.0;
const BODY: f32 = 13.0;
const SMALL: f32 = 12.5;

const CRASH_NOTICE: &str =
    "Rhea closed unexpectedly last time. Save a report so the cause can be found.";

use FontWeight::{Medium, Regular, SemiBold};

/// `26s`, `1m 30s` or `2m`.
fn short_length(secs: u32) -> String {
    match (secs / 60, secs % 60) {
        (0, s) => format!("{s}s"),
        (m, 0) => format!("{m}m"),
        (m, s) => format!("{m}m {s}s"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonLook {
    /// Filled with the strongest color; one per area at most.
    Primary,
    /// Outlined and filled.
    Normal,
    /// Text only until hovered.
    Quiet,
}

#[derive(Clone)]
struct Button<'a> {
    label: &'a str,
    icon: Option<Icon>,
    dot: Option<Dot>,
    keys: Option<String>,
    look: ButtonLook,
    small: bool,
    enabled: bool,
    tip: Option<&'a str>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dot {
    Hollow,
    Stop,
}

impl<'a> Button<'a> {
    fn new(label: &'a str, look: ButtonLook) -> Self {
        Self {
            label,
            icon: None,
            dot: None,
            keys: None,
            look,
            small: false,
            enabled: true,
            tip: None,
        }
    }

    fn small(label: &'a str, look: ButtonLook) -> Self {
        Self {
            small: true,
            ..Self::new(label, look)
        }
    }

    fn height(&self) -> f32 {
        if self.small { 30.0 } else { 40.0 }
    }

    fn padding(&self) -> f32 {
        match (self.look, self.small) {
            (ButtonLook::Quiet, _) => 7.0,
            (_, true) => 11.0,
            (_, false) => 15.0,
        }
    }

    fn font(&self) -> (f32, FontWeight) {
        if self.small {
            (SMALL, Medium)
        } else {
            (BODY, SemiBold)
        }
    }
}

struct Painter<'a, 'p> {
    c: Canvas<'p>,
    ui: &'a mut Ui,
    st: &'a AppState,
    pal: &'static Palette,
    w: f32,
    h: f32,
    clip: Rect,
    group: u8,
    tip: Option<(Rect, String)>,
}

/// Draws one frame; `scale` is device pixels per logical pixel.
pub fn render_ui(pixmap: &mut Pixmap, state: &AppState, ui: &mut Ui, scale: f32) {
    let pal = Palette::for_mode(state.theme);
    let w = pixmap.width() as f32 / scale;
    let h = pixmap.height() as f32 / scale;
    if ui.last_mode != state.mode {
        ui.last_mode = state.mode;
        ui.selection = None;
    }
    ui.zones.clear();
    ui.previews.retain_mut(|p| std::mem::take(&mut p.used));
    ui.replay_bar = None;
    ui.volume_tracks = [None; 2];
    ui.scroll_area = ScrollArea::default();

    let mut p = Painter {
        c: Canvas::new(pixmap, scale),
        ui,
        st: state,
        pal,
        w,
        h,
        clip: Rect::new(0.0, 0.0, w, h),
        group: GROUP_CONTENT,
        tip: None,
    };
    p.c.clear(pal.bg);

    let notice = p.measure_notice();
    let top = HEADER_H + notice.as_ref().map_or(0.0, |n| n.height);
    match p.ui.tab {
        Tab::Clips => p.clips_tab(top),
        Tab::Settings => p.settings_tab(top),
    }
    if let Some(notice) = notice {
        p.notice(&notice);
    }
    p.header();
    p.menu();
    p.tooltip();
}

pub fn render_screenshot_png(
    state: &AppState,
    ui: &mut Ui,
    width: u32,
    height: u32,
    scale: f32,
    out: &Path,
) -> Result<(), String> {
    let px = |v: u32| (v as f32 * scale).round() as u32;
    let mut pixmap =
        Pixmap::new(px(width), px(height)).ok_or_else(|| "screenshot is too large".to_string())?;
    render_ui(&mut pixmap, state, ui, scale);
    let file = File::create(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), pixmap.width(), pixmap.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(pixmap.data()))
        .map_err(|e| format!("write {}: {e}", out.display()))
}

struct Notice {
    lines: Vec<String>,
    height: f32,
    crash: bool,
}

impl Painter<'_, '_> {
    /// Text centered vertically on `cy`, starting at `x`.
    fn text(&mut self, s: &str, x: f32, cy: f32, size: f32, weight: FontWeight, color: Color) {
        self.c
            .draw_text(s, x, cy - size * 0.56, size, weight, color);
    }

    fn width(&self, s: &str, size: f32, weight: FontWeight) -> f32 {
        self.c.measure_text(s, size, weight)
    }

    /// Wrapped text; returns the height used.
    fn paragraph(&mut self, s: &str, x: f32, y: f32, max_w: f32, size: f32, color: Color) -> f32 {
        let line_h = (size * 1.4).round();
        let lines = self.c.wrap_text(s, max_w, size, Regular);
        for (i, line) in lines.iter().enumerate() {
            let cy = y + line_h * (i as f32 + 0.5);
            self.text(line, x, cy, size, Regular, color);
        }
        line_h * lines.len() as f32
    }

    fn zone(&mut self, rect: Rect, target: Target, focusable: bool) {
        let c = self.clip;
        let (x, y) = (rect.x.max(c.x), rect.y.max(c.y));
        let visible = Rect::new(
            x,
            y,
            (rect.right().min(c.right()) - x).max(-1.0),
            (rect.bottom().min(c.bottom()) - y).max(-1.0),
        );
        self.ui.zones.push(Zone {
            rect: visible,
            full: rect,
            target,
            focusable,
            group: self.group,
        });
    }

    /// Whether the pointer is over `rect` and would click it.
    fn hot(&self, rect: Rect) -> bool {
        let free = match self.group {
            GROUP_MENU => true,
            _ => self.ui.menu.is_none() && self.ui.drag.is_none(),
        };
        free && self
            .ui
            .pointer
            .is_some_and(|(x, y)| rect.contains(x, y) && self.clip.contains(x, y))
    }

    fn focused(&self, target: &Target) -> bool {
        self.ui.focus_visible
            && self
                .ui
                .focus
                .as_ref()
                .is_some_and(|f| same_control(f, target))
    }

    fn focus_ring(&mut self, rect: Rect, radius: f32, target: &Target) {
        if self.focused(target) {
            self.c
                .stroke_round_rect(rect.inset(-3.0), radius + 3.0, 2.0, self.pal.focus);
        }
    }

    fn button_width(&self, b: &Button) -> f32 {
        let (size, weight) = b.font();
        let mut w = b.padding() * 2.0;
        if !b.label.is_empty() {
            w += self.width(b.label, size, weight);
        }
        if b.icon.is_some() {
            w += 16.0 + if b.label.is_empty() { 0.0 } else { 8.0 };
        }
        if b.dot.is_some() {
            w += 9.0 + 9.0;
        }
        if let Some(keys) = &b.keys {
            w += 9.0 + self.width(keys, 11.0, Medium) + 12.0;
        }
        w.ceil()
    }

    fn button(&mut self, x: f32, y: f32, b: &Button, target: Target) -> Rect {
        let rect = Rect::new(x, y, self.button_width(b), b.height());
        self.button_in(rect, b, target);
        rect
    }

    fn button_in(&mut self, rect: Rect, b: &Button, target: Target) {
        let pal = self.pal;
        let hot = b.enabled && self.hot(rect);
        let radius = if b.small { 8.0 } else { 10.0 };
        let (fill, border, ink) = match b.look {
            ButtonLook::Primary => (
                Some(pal.lit.with_alpha(if hot { 225 } else { 255 })),
                None,
                pal.on_lit,
            ),
            ButtonLook::Normal => (
                Some(if hot { pal.surface_2 } else { pal.surface }),
                Some(pal.line_strong),
                pal.text,
            ),
            ButtonLook::Quiet => (
                hot.then_some(pal.surface_2),
                None,
                if hot { pal.text } else { pal.muted },
            ),
        };
        let dim = |c: Color| {
            if b.enabled {
                c
            } else {
                c.with_alpha((u32::from(c.a) * 2 / 5) as u8)
            }
        };
        if let Some(fill) = fill {
            self.c.fill_round_rect(rect, radius, dim(fill));
        }
        if let Some(border) = border {
            self.c.stroke_round_rect(rect, radius, 1.0, dim(border));
        }
        let ink = dim(ink);
        let (size, weight) = b.font();
        let cy = rect.center_y();
        let mut x = rect.x + (rect.w - self.button_width(b)) * 0.5 + b.padding();
        if let Some(icon) = b.icon {
            self.c.icon(icon, x, cy - 8.0, 16.0, ink);
            x += 24.0;
        }
        if let Some(dot) = b.dot {
            match dot {
                Dot::Hollow => self.c.stroke_circle(x + 4.5, cy, 3.5, 2.0, dim(pal.muted)),
                Dot::Stop => {
                    self.c
                        .fill_round_rect(Rect::new(x, cy - 4.5, 9.0, 9.0), 2.0, pal.red);
                }
            }
            x += 18.0;
        }
        if !b.label.is_empty() {
            self.text(b.label, x, cy, size, weight, ink);
            x += self.width(b.label, size, weight) + 9.0;
        }
        if let Some(keys) = &b.keys {
            let w = self.width(keys, 11.0, Medium) + 12.0;
            let cap = Rect::new(x, cy - 9.0, w, 18.0);
            self.c.fill_round_rect(cap, 5.0, ink.with_alpha(36));
            self.text(keys, x + 6.0, cy, 11.0, Medium, ink);
        }
        self.focus_ring(rect, radius, &target);
        if hot && let Some(tip) = b.tip {
            self.tip = Some((rect, tip.to_string()));
        }
        if b.enabled {
            self.zone(rect, target, true);
        } else {
            self.zone(rect, Target::Blank, false);
        }
    }

    /// An icon-only button with a tooltip.
    fn icon_button(&mut self, x: f32, y: f32, icon: Icon, tip: &str, target: Target, danger: bool) {
        let rect = Rect::new(x, y, 30.0, 30.0);
        let hot = self.hot(rect);
        let ink = match (hot, danger) {
            (true, true) => self.pal.red_text,
            (true, false) => self.pal.text,
            _ => self.pal.muted,
        };
        if hot {
            self.c.fill_round_rect(rect, 8.0, self.pal.surface_2);
            self.tip = Some((rect, tip.to_string()));
        }
        self.c.icon(icon, x + 7.0, y + 7.0, 16.0, ink);
        self.focus_ring(rect, 8.0, &target);
        self.zone(rect, target, true);
    }

    /// The track of an on/off switch, 36 by 20.
    fn switch_track(&mut self, x: f32, cy: f32, on: bool, enabled: bool) {
        let pal = self.pal;
        let rect = Rect::new(x, cy - 10.0, 36.0, 20.0);
        let alpha = if enabled { 255 } else { 115 };
        let (fill, knob, kx) = if on {
            (pal.lit, pal.on_lit, x + 26.0)
        } else {
            (pal.surface_2, pal.muted, x + 10.0)
        };
        self.c.fill_round_rect(rect, 10.0, fill.with_alpha(alpha));
        if !on {
            self.c
                .stroke_round_rect(rect, 10.0, 1.0, pal.line_strong.with_alpha(alpha));
        }
        self.c.fill_circle(kx, cy, 7.0, knob);
    }

    /// The text currently being typed, with its selection and caret.
    fn edit_text(&mut self, area: Rect, size: f32, weight: FontWeight, align_right: bool) {
        let Some(edit) = self.ui.edit.as_ref() else {
            return;
        };
        let text = edit.text.text();
        let selection = edit.text.selection();
        let measure = |chars: usize| self.c.measure_text(&edit.text.prefix(chars), size, weight);
        let total = self.c.measure_text(&text, size, weight);
        let caret = measure(edit.text.caret());
        let (from, to) = (measure(selection.start), measure(selection.end));
        let mut x = if align_right {
            area.right() - total - 1.0
        } else {
            area.x
        };
        if x + caret > area.right() - 1.0 {
            x = area.right() - 1.0 - caret;
        }
        if x + caret < area.x {
            x = area.x - caret;
        }
        self.ui.edit_geometry = Some(EditGeometry { x, size, weight });

        let line = Rect::new(
            (x + from).max(area.x),
            area.center_y() - size * 0.72,
            0.0,
            size * 1.44,
        );
        if !selection.is_empty() {
            let w = (x + to).min(area.right()) - line.x;
            self.c
                .fill_round_rect(Rect { w, ..line }, 2.0, self.pal.text.with_alpha(56));
        }
        self.c.text_bounds = Some((area.x, area.right()));
        self.text(&text, x, area.center_y(), size, weight, self.pal.text);
        self.c.text_bounds = None;
        self.c.fill_rect(
            Rect::new(x + caret - 0.5, line.y, 1.25, line.h),
            self.pal.text,
        );
    }

    fn is_editing(&self, target: &EditTarget) -> bool {
        self.ui.edit.as_ref().is_some_and(|e| e.target == *target)
    }

    /// Registers the scrolling area and returns how far it is scrolled.
    fn begin_scroll(&mut self, view: Rect, content: f32) -> f32 {
        self.ui.scroll_area = ScrollArea {
            view: Some(view),
            content,
        };
        let clamped = self.ui.scroll_y();
        self.ui.set_scroll(clamped);
        self.clip = view;
        self.ui.scroll_y()
    }

    fn end_scroll(&mut self) {
        let area = self.ui.scroll_area;
        if let Some(view) = area.view
            && area.max() > 0.0
        {
            let thumb = scrollbar_thumb(&area, self.ui.scroll_y());
            let grip = Rect::new(view.right() - 11.0, view.y, 11.0, view.h);
            let active = matches!(self.ui.drag, Some(crate::ui::Drag::Scrollbar { .. }));
            let color = if active || self.hot(grip) {
                self.pal.muted
            } else {
                self.pal.line_strong
            };
            self.c.fill_round_rect(thumb, 2.5, color);
            self.zone(grip, Target::Scrollbar, false);
        }
        self.clip = Rect::new(0.0, 0.0, self.w, self.h);
    }

    fn header(&mut self) {
        let pal = self.pal;
        self.group = GROUP_HEADER;
        let bar = Rect::new(0.0, 0.0, self.w, HEADER_H);
        self.c.fill_rect(bar, pal.panel);
        self.c
            .fill_rect(Rect::new(0.0, HEADER_H - 1.0, self.w, 1.0), pal.line);
        self.zone(bar, Target::Blank, false);
        let tile = match pal.mode {
            ThemeMode::Dark => pal.surface,
            ThemeMode::Light => pal.lit,
        };
        self.c.draw_rhea_mark(14.0, 12.0, 26.0, tile, pal.red);

        let mut x = 54.0;
        for (tab, label) in [(Tab::Clips, "Clips"), (Tab::Settings, "Settings")] {
            let w = self.width(label, BODY, Medium) + 24.0;
            let rect = Rect::new(x, 0.0, w, HEADER_H);
            let current = self.ui.tab == tab;
            let ink = if current || self.hot(rect) {
                pal.text
            } else {
                pal.muted
            };
            self.text(label, x + 12.0, HEADER_H * 0.5, BODY, Medium, ink);
            if current {
                self.c
                    .fill_rect(Rect::new(x, HEADER_H - 2.0, w, 2.0), pal.text);
            }
            let target = Target::Tab(tab);
            self.focus_ring(rect.inset(7.0), 6.0, &target);
            self.zone(rect, target, true);
            x += w + 2.0;
        }

        let mut right = self.w - 12.0 - 30.0;
        self.icon_button(
            right,
            10.0,
            Icon::Help,
            "Keyboard shortcuts (F1)",
            Target::Help,
            false,
        );
        if self.ui.tab == Tab::Clips {
            return;
        }
        right -= 10.0;
        let ready = ready_seconds(self.st);
        let (label, lit) = match self.st.mode {
            RecorderMode::Recording | RecorderMode::Flushing => (
                format_clock_mmss(self.st.stats.recording_elapsed_secs),
                true,
            ),
            RecorderMode::Armed => (format!("Replay {}", short_length(ready)), true),
            RecorderMode::Idle => ("Replay off".into(), false),
        };
        if self.st.mode == RecorderMode::Armed {
            let saved = self.st.saved_flash;
            let button = Button {
                enabled: ready > 0,
                ..Button::small(
                    if saved { "Saved" } else { "Save clip" },
                    ButtonLook::Normal,
                )
            };
            let w = self
                .button_width(&Button::small("Save clip", ButtonLook::Normal))
                .max(self.button_width(&button));
            right -= w;
            self.button_in(
                Rect::new(right, 10.0, w, 30.0),
                &button,
                Target::Act(UiAction::SaveReplay(None)),
            );
            right -= 14.0;
        }
        right -= self.width(&label, BODY, Regular);
        self.text(&label, right, HEADER_H * 0.5, BODY, Regular, pal.muted);
        self.status_dot(right - 14.0, HEADER_H * 0.5, lit);
    }

    fn status_dot(&mut self, cx: f32, cy: f32, lit: bool) {
        if lit {
            self.c.fill_circle(cx, cy, 4.5, self.pal.red);
        } else {
            self.c.stroke_circle(cx, cy, 3.5, 2.0, self.pal.faint);
        }
    }

    fn measure_notice(&self) -> Option<Notice> {
        let crash = self.st.previous_run_crashed;
        let text = if crash {
            CRASH_NOTICE
        } else {
            self.st
                .stats
                .last_status_message
                .as_deref()
                .or(self.st.diagnostic_error.as_deref())?
        };
        let room = self.w - PAD * 2.0 - 40.0 - if crash { 104.0 } else { 0.0 };
        let lines = self.c.wrap_text(text, room, BODY, Regular);
        let height = (lines.len() as f32 * 18.0 + 18.0).max(44.0);
        Some(Notice {
            lines,
            height,
            crash,
        })
    }

    fn notice(&mut self, notice: &Notice) {
        let pal = self.pal;
        self.group = GROUP_HEADER;
        let bar = Rect::new(0.0, HEADER_H, self.w, notice.height);
        self.c.fill_rect(bar, pal.surface);
        self.c
            .fill_rect(Rect::new(0.0, bar.bottom() - 1.0, self.w, 1.0), pal.line);
        self.c
            .fill_rect(Rect::new(0.0, bar.y, 3.0, bar.h), pal.amber);
        self.zone(bar, Target::Blank, false);
        let first = bar.center_y() - 9.0 * (notice.lines.len() as f32 - 1.0);
        for (i, line) in notice.lines.iter().enumerate() {
            let cy = first + 18.0 * i as f32;
            self.text(line, PAD, cy, BODY, Regular, pal.text);
        }
        let y = bar.center_y() - 15.0;
        if notice.crash {
            let button = Button::small("Save report", ButtonLook::Normal);
            let x = self.w - 48.0 - self.button_width(&button);
            self.button(x, y, &button, Target::Act(UiAction::SaveDebugReport));
        }
        self.icon_button(
            self.w - 42.0,
            y,
            Icon::Close,
            "Dismiss",
            Target::Act(UiAction::DismissNotice),
            false,
        );
    }

    fn menu(&mut self) {
        let Some(open) = self.ui.menu else { return };
        let anchor = self
            .ui
            .zones
            .iter()
            .find(|z| z.target == Target::Menu(open.kind))
            .map(|z| z.full);
        let entries = menu_entries(self.st, open.kind);
        let Some(anchor) = anchor else { return };
        self.group = GROUP_MENU;
        self.clip = Rect::new(0.0, 0.0, self.w, self.h);

        const GAP: f32 = 4.0;
        let row_h = |e: &MenuEntry| if e.detail.is_empty() { 34.0 } else { 48.0 };
        let below = self.h - 8.0 - anchor.bottom() - GAP;
        let above = anchor.y - GAP - 8.0;
        let wanted: f32 = entries.iter().map(&row_h).sum::<f32>() + 8.0;
        let room = if wanted <= below {
            below
        } else {
            below.max(above)
        };

        let mut first = 0;
        let mut last = entries.len();
        let height =
            |from: usize, to: usize| entries[from..to].iter().map(&row_h).sum::<f32>() + 8.0;
        while last > open.active + 1 && height(first, last) > room {
            last -= 1;
        }
        while first < open.active && height(first, last) > room {
            first += 1;
        }
        let h = height(first, last);
        let y = if h <= below {
            anchor.bottom() + GAP
        } else {
            (anchor.y - GAP - h).max(8.0)
        };
        let frame = Rect::new(anchor.x, y, anchor.w, h);
        let pal = self.pal;
        for i in 1..=6u8 {
            let grow = f32::from(i) * 2.0;
            let shade = Rect::new(
                frame.x - grow,
                frame.y - grow + 5.0,
                frame.w + grow * 2.0,
                frame.h + grow * 2.0,
            );
            let color = pal.shadow.with_alpha(pal.shadow.a / 14);
            self.c.fill_round_rect(shade, 10.0 + grow, color);
        }
        self.c.fill_round_rect(frame, 10.0, pal.surface);
        self.c.stroke_round_rect(frame, 10.0, 1.0, pal.line_strong);
        self.zone(frame, Target::Blank, false);

        let mut y = frame.y + 4.0;
        for (i, entry) in entries.iter().enumerate().take(last).skip(first) {
            let row = Rect::new(frame.x + 4.0, y, frame.w - 8.0, row_h(entry));
            if i == open.active {
                self.c.fill_round_rect(row, 6.0, pal.surface_2);
            }
            let title_y = if entry.detail.is_empty() {
                row.center_y()
            } else {
                row.y + 15.0
            };
            if entry.selected {
                self.c.fill_circle(row.x + 14.0, title_y, 3.0, pal.text);
            }
            let room = row.w - 38.0;
            let title = self.c.fit_text_ellipsis(&entry.title, room, BODY, Regular);
            self.text(&title, row.x + 28.0, title_y, BODY, Regular, pal.text);
            if !entry.detail.is_empty() {
                let detail = self.c.fit_text_ellipsis(&entry.detail, room, 12.0, Regular);
                self.text(
                    &detail,
                    row.x + 28.0,
                    row.y + 33.0,
                    12.0,
                    Regular,
                    pal.muted,
                );
            }
            self.zone(row, Target::MenuItem(i), false);
            y += row.h;
        }
    }

    fn tooltip(&mut self) {
        let Some((anchor, text)) = self.tip.take() else {
            return;
        };
        let w = self.width(&text, 12.0, Regular) + 16.0;
        let x = (anchor.x + (anchor.w - w) * 0.5).clamp(6.0, (self.w - w - 6.0).max(6.0));
        let below = anchor.bottom() + 6.0;
        let y = if below + 26.0 > self.h - 4.0 {
            anchor.y - 32.0
        } else {
            below
        };
        let rect = Rect::new(x, y, w, 26.0);
        self.c.fill_round_rect(rect, 6.0, self.pal.lit);
        self.text(
            &text,
            x + 8.0,
            rect.center_y(),
            12.0,
            Regular,
            self.pal.on_lit,
        );
    }

    /// Estimated sizes, always computed from what the settings screen currently shows.
    fn cost_items(&self) -> [(String, String); 3] {
        let secs = self.st.config.replay_seconds;
        let draft = &self.st.draft;
        [
            (
                format!("{} clip", short_length(secs)),
                format_bytes(draft.estimated_bytes(secs)),
            ),
            (
                "Replay memory".into(),
                format_bytes(draft.replay_memory_bytes(secs)),
            ),
            (
                "1 hour recording".into(),
                format_bytes(draft.estimated_bytes(3600)),
            ),
        ]
    }
}
