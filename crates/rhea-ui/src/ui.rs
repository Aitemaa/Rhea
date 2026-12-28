//! Interaction state shared by every platform window: tabs, focus, text entry, menus, dragging
//! and scrolling. Input events go in, [`UiAction`]s come out.

use std::path::PathBuf;
use std::sync::Arc;

use rhea_core::settings::{
    self, MAX_BITRATE_KBPS, MAX_FPS, MAX_REPLAY_SECONDS, MIN_BITRATE_KBPS, MIN_FPS, MIN_HEIGHT,
    MIN_REPLAY_SECONDS,
};
use rhea_core::{
    AppState, Field, GpuPreference, RecorderMode, Resolution, RheaConfig, Thumbnail, UiAction,
    VideoCodec,
};
use tiny_skia::Pixmap;

use crate::draw::Rect;
use crate::edit::TextEdit;
use crate::text::{FontWeight, caret_at};

const WHEEL_STEP: f32 = 30.0;
const VOLUME_STEP: i32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Clips,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Video,
    Audio,
    Replay,
    Shortcuts,
    General,
}

impl Section {
    pub const ALL: [Self; 5] = [
        Self::Video,
        Self::Audio,
        Self::Replay,
        Self::Shortcuts,
        Self::General,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Replay => "Replay",
            Self::Shortcuts => "Shortcuts",
            Self::General => "General",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSource {
    Desktop,
    Mic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuKind {
    Display,
    Gpu,
    DesktopDevice,
    MicDevice,
}

/// Something on screen that can be clicked, dragged or focused.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// Covers whatever is underneath without doing anything.
    Blank,
    Act(UiAction),
    Tab(Tab),
    Section(Section),
    Help,
    JumpToField(Field),
    JumpToCodec,
    Field(Field),
    Step(Field, i32),
    Menu(MenuKind),
    MenuItem(usize),
    ReplayBar,
    Volume(AudioSource),
    Scrollbar,
    StartRename(PathBuf),
    RenameField(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cursor {
    Arrow,
    Text,
    ResizeHorizontal,
}

#[derive(Debug, Clone)]
pub struct Zone {
    /// The part that is visible and clickable.
    pub rect: Rect,
    /// The whole control, even where it is scrolled out of view.
    pub full: Rect,
    pub target: Target,
    pub focusable: bool,
    pub group: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Enter,
    Escape,
    Tab,
    Space,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    F1,
    /// A letter key by its lowercase name, whatever the modifiers.
    Letter(char),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    /// Alt or the Windows key.
    pub other: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InputEvent {
    PointerMove(f32, f32),
    PointerDown(f32, f32),
    PointerUp,
    PointerLeave,
    /// The system took the mouse away in the middle of a click or drag.
    PointerCancel,
    /// Right click.
    PointerReset(f32, f32),
    /// Logical pixels; positive scrolls down.
    Wheel(f32),
    Key(Key, Mods),
    /// A typed character, sent after the matching key event.
    Text(char),
    FocusLost,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum EditTarget {
    Field(Field),
    Rename(PathBuf),
}

#[derive(Debug, Clone)]
pub(crate) struct ActiveEdit {
    pub target: EditTarget,
    pub text: TextEdit,
    pub original: String,
}

/// Where the text being edited was last drawn, for placing the caret with the mouse.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EditGeometry {
    pub x: f32,
    pub size: f32,
    pub weight: FontWeight,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Drag {
    ReplayBar,
    Volume(AudioSource),
    Scrollbar { grab: f32 },
    Text,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct OpenMenu {
    pub kind: MenuKind,
    pub active: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct MenuEntry {
    pub title: String,
    pub detail: String,
    pub selected: bool,
    pub action: UiAction,
}

/// Scroll position of the current list or settings page, as last drawn.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ScrollArea {
    pub view: Option<Rect>,
    pub content: f32,
}

impl ScrollArea {
    pub fn max(&self) -> f32 {
        self.view
            .map_or(0.0, |v| (self.content - v.h).max(0.0).ceil())
    }
}

/// A clip preview scaled to its size on screen.
#[derive(Debug)]
pub(crate) struct Preview {
    pub source: Arc<Thumbnail>,
    pub sprite: Pixmap,
    /// Whether the last frame drew it; unused previews are dropped.
    pub used: bool,
}

#[derive(Debug)]
pub struct Ui {
    pub tab: Tab,
    pub section: Section,
    pub(crate) pointer: Option<(f32, f32)>,
    pub(crate) focus: Option<Target>,
    pub(crate) focus_visible: bool,
    pub(crate) edit: Option<ActiveEdit>,
    pub(crate) edit_geometry: Option<EditGeometry>,
    pub(crate) menu: Option<OpenMenu>,
    /// Why the last typed value was changed or refused.
    pub(crate) note: Option<(Field, String)>,
    /// Seconds to save when less than the whole replay.
    pub(crate) selection: Option<u32>,
    pub(crate) drag: Option<Drag>,
    pub(crate) pressed: Option<Target>,
    pub(crate) scroll: [f32; 6],
    pub(crate) scroll_area: ScrollArea,
    /// Height of each settings page when it was last drawn.
    pub(crate) last_content: [f32; 5],
    pub(crate) replay_bar: Option<Rect>,
    pub(crate) volume_tracks: [Option<Rect>; 2],
    pub(crate) zones: Vec<Zone>,
    pub(crate) previews: Vec<Preview>,
    pub(crate) last_mode: RecorderMode,
    wheel: f32,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            tab: Tab::Clips,
            section: Section::Video,
            pointer: None,
            focus: None,
            focus_visible: false,
            edit: None,
            edit_geometry: None,
            menu: None,
            note: None,
            selection: None,
            drag: None,
            pressed: None,
            scroll: [0.0; 6],
            scroll_area: ScrollArea::default(),
            last_content: [0.0; 5],
            replay_bar: None,
            volume_tracks: [None; 2],
            zones: Vec::new(),
            previews: Vec::new(),
            last_mode: RecorderMode::Idle,
            wheel: 0.0,
        }
    }
}

/// Whole seconds of replay that could be saved right now.
pub(crate) fn ready_seconds(state: &AppState) -> u32 {
    (state.stats.buffer_duration_secs.max(0.0) as u32).min(state.config.replay_seconds)
}

pub(crate) fn draft_height(state: &AppState) -> u32 {
    let screen = state.draft_screen();
    state
        .draft
        .resolution
        .resolve(screen.width, screen.height)
        .1
}

fn field_text(state: &AppState, field: Field) -> String {
    match field {
        Field::Bitrate => settings::format_mbps(state.draft.bitrate_kbps),
        Field::Resolution => draft_height(state).to_string(),
        Field::Fps => state.draft.fps.to_string(),
        Field::ReplayLength => state.config.replay_seconds.to_string(),
        Field::DesktopVolume => state.config.desktop_volume_pct.to_string(),
        Field::MicVolume => state.config.mic_volume_pct.to_string(),
    }
}

impl Ui {
    fn page(&self) -> usize {
        match self.tab {
            Tab::Clips => 0,
            Tab::Settings => 1 + self.section as usize,
        }
    }

    pub(crate) fn scroll_y(&self) -> f32 {
        self.scroll[self.page()]
    }

    pub(crate) fn set_scroll(&mut self, y: f32) {
        let page = self.page();
        self.scroll[page] = y.clamp(0.0, self.scroll_area.max());
    }

    /// Whether the mouse is held on something that should keep receiving its movement.
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn is_editing(&self) -> bool {
        self.edit.is_some()
    }

    /// Opens the shortcuts page.
    pub fn show_shortcuts(&mut self) {
        self.go_to(Section::Shortcuts);
    }

    pub fn show_clips(&mut self) {
        self.tab = Tab::Clips;
        self.menu = None;
    }

    pub fn go_to(&mut self, section: Section) {
        self.tab = Tab::Settings;
        self.section = section;
        self.menu = None;
        self.note = None;
        self.focus = None;
    }

    pub(crate) fn hit(&self, x: f32, y: f32) -> Option<&Zone> {
        self.zones.iter().rev().find(|z| z.rect.contains(x, y))
    }

    pub fn pointer(&self) -> Option<(f32, f32)> {
        self.pointer
    }

    /// The middle of a control that was on screen in the last frame.
    pub fn center_of(&self, target: &Target) -> Option<(f32, f32)> {
        self.zones
            .iter()
            .rfind(|z| same_control(&z.target, target))
            .map(|z| (z.rect.x + z.rect.w * 0.5, z.rect.center_y()))
    }

    pub fn cursor(&self) -> Cursor {
        if self.drag == Some(Drag::ReplayBar) {
            return Cursor::ResizeHorizontal;
        }
        let Some((x, y)) = self.pointer else {
            return Cursor::Arrow;
        };
        match self.hit(x, y).map(|z| &z.target) {
            Some(Target::Field(_) | Target::RenameField(_)) => Cursor::Text,
            Some(Target::ReplayBar) => Cursor::ResizeHorizontal,
            _ => Cursor::Arrow,
        }
    }

    /// Seconds to save when the user picked less than the whole replay.
    pub(crate) fn selected_seconds(&self, state: &AppState) -> Option<u32> {
        self.selection
            .filter(|_| state.mode == RecorderMode::Armed)
            .filter(|&s| s < ready_seconds(state))
    }

    pub fn handle(&mut self, state: &AppState, event: InputEvent) -> Vec<UiAction> {
        match event {
            InputEvent::PointerMove(x, y) => {
                self.pointer = Some((x, y));
                self.track_menu_hover(x, y);
                self.drag_to(state, x, y)
            }
            InputEvent::PointerDown(x, y) => {
                self.pointer = Some((x, y));
                self.press(state, x, y)
            }
            InputEvent::PointerUp => self.release(state),
            InputEvent::PointerLeave => {
                self.pointer = None;
                Vec::new()
            }
            InputEvent::PointerCancel => {
                self.drag = None;
                self.pressed = None;
                Vec::new()
            }
            InputEvent::PointerReset(x, y) => match self.hit(x, y).map(|z| z.target.clone()) {
                Some(Target::Volume(source)) => vec![set_volume(source, 100)],
                _ => Vec::new(),
            },
            InputEvent::Wheel(dy) => self.wheel(state, dy),
            InputEvent::Key(key, mods) => self.key(state, key, mods),
            InputEvent::Text(ch) => self.text(ch),
            InputEvent::FocusLost => {
                self.menu = None;
                self.drag = None;
                self.pressed = None;
                self.commit_edit(state)
            }
        }
    }

    fn track_menu_hover(&mut self, x: f32, y: f32) {
        if let Some(&Target::MenuItem(i)) = self.hit(x, y).map(|z| &z.target)
            && let Some(menu) = self.menu.as_mut()
        {
            menu.active = i;
        }
    }

    fn drag_to(&mut self, state: &AppState, x: f32, y: f32) -> Vec<UiAction> {
        match self.drag {
            Some(Drag::ReplayBar) => self.pick_length(state, x),
            Some(Drag::Volume(source)) => return self.volume_at(source, x),
            Some(Drag::Scrollbar { grab }) => {
                if let Some(view) = self.scroll_area.view {
                    let travel = (view.h - scrollbar_length(&self.scroll_area)).max(1.0);
                    self.set_scroll((y - grab - view.y) / travel * self.scroll_area.max());
                }
            }
            Some(Drag::Text) => self.place_caret(x, true),
            None => {}
        }
        Vec::new()
    }

    fn pick_length(&mut self, state: &AppState, x: f32) {
        let (Some(bar), ready) = (self.replay_bar, ready_seconds(state)) else {
            return;
        };
        if ready == 0 {
            return;
        }
        let from_now = 1.0 - (x - bar.x) / bar.w.max(1.0);
        let seconds = (from_now * state.config.replay_seconds as f32)
            .round()
            .max(1.0) as u32;
        self.selection = (seconds < ready).then_some(seconds);
    }

    fn volume_at(&self, source: AudioSource, x: f32) -> Vec<UiAction> {
        let Some(track) = self.volume_tracks[source as usize] else {
            return Vec::new();
        };
        let t = ((x - track.x) / track.w.max(1.0)).clamp(0.0, 1.0);
        let pct = (t * f32::from(RheaConfig::MAX_AUDIO_VOLUME_PCT)).round() as u8;
        let pct = if (97..=103).contains(&pct) { 100 } else { pct };
        vec![set_volume(source, pct)]
    }

    fn place_caret(&mut self, x: f32, extend: bool) {
        if let (Some(edit), Some(g)) = (self.edit.as_mut(), self.edit_geometry) {
            let caret = caret_at(&edit.text.text(), x - g.x, g.size, g.weight);
            edit.text.place(caret, extend);
        }
    }

    fn press(&mut self, state: &AppState, x: f32, y: f32) -> Vec<UiAction> {
        let target = self
            .hit(x, y)
            .map_or(Target::Blank, |zone| zone.target.clone());
        self.focus_visible = false;

        if let Some(menu) = self.menu {
            match target {
                Target::MenuItem(i) => return self.choose(state, menu.kind, i),
                Target::Menu(kind) if kind == menu.kind => {
                    self.menu = None;
                    return Vec::new();
                }
                _ => self.menu = None,
            }
        }

        let same_edit = match (&target, self.edit.as_ref().map(|e| &e.target)) {
            (Target::Field(f) | Target::Step(f, _), Some(EditTarget::Field(e))) => f == e,
            (Target::RenameField(p), Some(EditTarget::Rename(e))) => p == e,
            _ => false,
        };
        let mut out = if same_edit {
            Vec::new()
        } else {
            self.commit_edit(state)
        };
        match &target {
            Target::Field(_) | Target::RenameField(_) if same_edit => {
                self.place_caret(x, false);
                self.drag = Some(Drag::Text);
            }
            Target::Field(field) => self.edit_field(state, *field),
            Target::ReplayBar => {
                self.focus = Some(Target::ReplayBar);
                self.drag = Some(Drag::ReplayBar);
                self.pick_length(state, x);
            }
            Target::Volume(source) => {
                self.focus = Some(target.clone());
                self.drag = Some(Drag::Volume(*source));
                out.extend(self.volume_at(*source, x));
            }
            Target::Scrollbar => {
                let thumb = scrollbar_thumb(&self.scroll_area, self.scroll_y());
                let grab = if y >= thumb.y && y <= thumb.bottom() {
                    y - thumb.y
                } else {
                    thumb.h * 0.5
                };
                self.drag = Some(Drag::Scrollbar { grab });
                self.drag_to(state, x, y);
            }
            Target::Blank => self.focus = None,
            _ => {
                self.focus = Some(target.clone());
                self.pressed = Some(target);
            }
        }
        out
    }

    fn release(&mut self, state: &AppState) -> Vec<UiAction> {
        self.drag = None;
        let Some(pressed) = self.pressed.take() else {
            return Vec::new();
        };
        let over = self.pointer.is_some_and(|(x, y)| {
            self.hit(x, y)
                .is_some_and(|zone| same_control(&zone.target, &pressed))
        });
        if over {
            self.activate(state, pressed)
        } else {
            Vec::new()
        }
    }

    pub(crate) fn activate(&mut self, state: &AppState, target: Target) -> Vec<UiAction> {
        match target {
            Target::Act(action) => {
                self.note = None;
                if matches!(action, UiAction::SaveReplay(_) | UiAction::SaveThenApply) {
                    self.selection = None;
                    self.scroll[0] = 0.0;
                }
                vec![action]
            }
            Target::Tab(tab) => {
                self.tab = tab;
                self.note = None;
                cancel_capture(state)
            }
            Target::Section(section) => {
                self.section = section;
                self.note = None;
                cancel_capture(state)
            }
            Target::Help => {
                self.show_shortcuts();
                Vec::new()
            }
            Target::JumpToField(field) => {
                self.go_to(Section::Video);
                self.edit_field(state, field);
                Vec::new()
            }
            Target::JumpToCodec => {
                self.go_to(Section::Video);
                self.focus = Some(Target::Act(UiAction::SetCodec(state.draft.codec)));
                self.focus_visible = true;
                Vec::new()
            }
            Target::Field(field) => {
                self.edit_field(state, field);
                Vec::new()
            }
            Target::Step(field, by) => self.step(state, field, by),
            Target::Menu(kind) => {
                let active = menu_entries(state, kind)
                    .iter()
                    .position(|e| e.selected)
                    .unwrap_or(0);
                self.menu = Some(OpenMenu { kind, active });
                Vec::new()
            }
            Target::StartRename(path) => {
                self.start_rename(state, path);
                Vec::new()
            }
            Target::MenuItem(i) => match self.menu {
                Some(menu) => self.choose(state, menu.kind, i),
                None => Vec::new(),
            },
            Target::Blank
            | Target::ReplayBar
            | Target::Volume(_)
            | Target::Scrollbar
            | Target::RenameField(_) => Vec::new(),
        }
    }

    fn choose(&mut self, state: &AppState, kind: MenuKind, index: usize) -> Vec<UiAction> {
        self.menu = None;
        self.note = None;
        self.focus = Some(Target::Menu(kind));
        menu_entries(state, kind)
            .into_iter()
            .nth(index)
            .filter(|entry| !entry.selected)
            .map(|entry| entry.action)
            .into_iter()
            .collect()
    }

    fn start_rename(&mut self, state: &AppState, path: PathBuf) {
        let Some(clip) = state.library.clips.iter().find(|c| c.path == path) else {
            return;
        };
        let name = clip.custom_name().unwrap_or_default().to_string();
        self.focus = Some(Target::RenameField(path.clone()));
        self.edit = Some(ActiveEdit {
            target: EditTarget::Rename(path),
            text: TextEdit::new(&name),
            original: name,
        });
        self.edit_geometry = None;
    }

    fn edit_field(&mut self, state: &AppState, field: Field) {
        let text = field_text(state, field);
        self.focus = Some(Target::Field(field));
        self.edit = Some(ActiveEdit {
            target: EditTarget::Field(field),
            text: TextEdit::new(&text),
            original: text,
        });
        self.edit_geometry = None;
    }

    /// Turns whatever was typed into an action and leaves the text field.
    fn commit_edit(&mut self, state: &AppState) -> Vec<UiAction> {
        let Some(edit) = self.edit.take() else {
            return Vec::new();
        };
        let text = edit.text.text();
        if text == edit.original {
            return Vec::new();
        }
        match edit.target {
            EditTarget::Rename(path) => vec![UiAction::RenameClip(path, text)],
            EditTarget::Field(field) => self.commit_field(state, field, &text),
        }
    }

    fn commit_field(&mut self, state: &AppState, field: Field, text: &str) -> Vec<UiAction> {
        self.note = None;
        let (action, note) = match parse_field(state, field, text) {
            Ok((action, note)) => (Some(action), note),
            Err(note) => (None, Some(note)),
        };
        self.note = note.map(|n| (field, n));
        if field == Field::ReplayLength {
            self.selection = None;
        }
        action.into_iter().collect()
    }

    fn step(&mut self, state: &AppState, field: Field, by: i32) -> Vec<UiAction> {
        let typed = match &self.edit {
            Some(edit) if edit.target == EditTarget::Field(field) => {
                parse_field(state, field, &edit.text.text())
                    .ok()
                    .map(|(action, _)| action)
            }
            _ => None,
        };
        self.note = None;
        let next = |from: u32, step: u32, min: u32, max: u32| {
            (i64::from(from) + i64::from(by) * i64::from(step))
                .clamp(i64::from(min), i64::from(max)) as u32
        };
        let screen = state.draft_screen();
        let action = match (field, typed) {
            (Field::Bitrate, typed) => {
                let from = match typed {
                    Some(UiAction::SetBitrateKbps(v)) => v,
                    _ => state.draft.bitrate_kbps,
                };
                UiAction::SetBitrateKbps(next(from, 1_000, MIN_BITRATE_KBPS, MAX_BITRATE_KBPS))
            }
            (Field::Resolution, typed) => {
                let from = match typed {
                    Some(UiAction::SetResolution(r)) => r,
                    _ => state.draft.resolution,
                }
                .resolve(screen.width, screen.height)
                .1;
                let max = screen.height & !1;
                UiAction::SetResolution(Resolution::Height(next(from, 2, MIN_HEIGHT.min(max), max)))
            }
            (Field::Fps, typed) => {
                let from = match typed {
                    Some(UiAction::SetFps(v)) => v,
                    _ => state.draft.fps,
                };
                UiAction::SetFps(next(from, 1, MIN_FPS, MAX_FPS))
            }
            (Field::ReplayLength, typed) => {
                let from = match typed {
                    Some(UiAction::SetReplaySeconds(v)) => v,
                    _ => state.config.replay_seconds,
                };
                self.selection = None;
                UiAction::SetReplaySeconds(next(from, 5, MIN_REPLAY_SECONDS, MAX_REPLAY_SECONDS))
            }
            (Field::DesktopVolume, _) => {
                return self.step_volume(state, AudioSource::Desktop, by);
            }
            (Field::MicVolume, _) => return self.step_volume(state, AudioSource::Mic, by),
        };
        // The field shows the stepped value, selected and ready for more typing.
        if let Some(edit) = self.edit.as_mut() {
            let mut preview = state.clone();
            preview.mode = RecorderMode::Idle;
            preview.apply_action(action.clone());
            let text = field_text(&preview, field);
            edit.text = TextEdit::new(&text);
            edit.original = text;
        }
        vec![action]
    }

    fn step_volume(&mut self, state: &AppState, source: AudioSource, by: i32) -> Vec<UiAction> {
        let current = match source {
            AudioSource::Desktop => state.config.desktop_volume_pct,
            AudioSource::Mic => state.config.mic_volume_pct,
        };
        let max = i32::from(RheaConfig::MAX_AUDIO_VOLUME_PCT);
        let pct = (i32::from(current) + by * VOLUME_STEP).clamp(0, max) as u8;
        if let Some(edit) = self.edit.as_mut() {
            let text = pct.to_string();
            edit.text = TextEdit::new(&text);
            edit.original = text;
        }
        vec![set_volume(source, pct)]
    }

    fn wheel(&mut self, state: &AppState, dy: f32) -> Vec<UiAction> {
        let hovered = self
            .pointer
            .and_then(|(x, y)| self.hit(x, y))
            .map(|z| z.target.clone());
        let adjusts = match (&hovered, &self.edit) {
            (Some(Target::Field(f)), Some(e)) => {
                (e.target == EditTarget::Field(*f)).then_some(Target::Field(*f))
            }
            (Some(Target::Volume(s)), _) if self.scroll_area.max() == 0.0 => {
                Some(Target::Volume(*s))
            }
            _ => None,
        };
        if self.menu.is_none() && adjusts.is_none() {
            self.wheel = 0.0;
            self.set_scroll(self.scroll_y() + dy);
            return Vec::new();
        }
        self.wheel += dy;
        let steps = (self.wheel / WHEEL_STEP) as i32;
        if steps == 0 {
            return Vec::new();
        }
        self.wheel = 0.0;
        if self.menu.is_some() {
            self.move_menu(state, steps.signum(), false);
            return Vec::new();
        }
        match adjusts {
            Some(Target::Field(field)) => self.step(state, field, -steps.signum()),
            Some(Target::Volume(source)) => self.step_volume(state, source, -steps.signum()),
            _ => Vec::new(),
        }
    }

    fn move_menu(&mut self, state: &AppState, by: i32, wrap: bool) {
        if let Some(menu) = self.menu.as_mut() {
            let len = menu_entries(state, menu.kind).len().max(1) as i32;
            let next = menu.active as i32 + by;
            menu.active = if wrap {
                next.rem_euclid(len)
            } else {
                next.clamp(0, len - 1)
            } as usize;
        }
    }

    fn text(&mut self, ch: char) -> Vec<UiAction> {
        if let Some(edit) = self.edit.as_mut() {
            edit.text.insert(ch);
        } else if matches!(ch, '?' | '/') {
            self.show_shortcuts();
        }
        Vec::new()
    }

    fn key(&mut self, state: &AppState, key: Key, mods: Mods) -> Vec<UiAction> {
        if mods.ctrl && matches!(key, Key::Letter('q' | 'w')) {
            let mut out = self.commit_edit(state);
            out.push(UiAction::Quit);
            return out;
        }
        if let Some(menu) = self.menu {
            match key {
                Key::Down => self.move_menu(state, 1, true),
                Key::Up => self.move_menu(state, -1, true),
                Key::Enter | Key::Space => return self.choose(state, menu.kind, menu.active),
                Key::Escape | Key::Tab => self.menu = None,
                _ => {}
            }
            return Vec::new();
        }
        if self.edit.is_some() {
            return self.edit_key(state, key, mods);
        }
        self.command_key(state, key, mods)
    }

    fn edit_key(&mut self, state: &AppState, key: Key, mods: Mods) -> Vec<UiAction> {
        let Some(edit) = self.edit.as_mut() else {
            return Vec::new();
        };
        let field = match edit.target {
            EditTarget::Field(field) => Some(field),
            EditTarget::Rename(_) => None,
        };
        let by = if mods.shift { 10 } else { 1 };
        match key {
            Key::Enter => {
                let out = self.commit_edit(state);
                self.focus_visible = field.is_some();
                return out;
            }
            Key::Escape => {
                self.edit = None;
                self.note = None;
                self.focus_visible = field.is_some();
            }
            Key::Tab => {
                let out = self.commit_edit(state);
                self.move_focus(state, mods.shift);
                return out;
            }
            Key::Up => {
                if let Some(field) = field {
                    return self.step(state, field, by);
                }
            }
            Key::Down => {
                if let Some(field) = field {
                    return self.step(state, field, -by);
                }
            }
            Key::Left => edit.text.left(mods.shift),
            Key::Right => edit.text.right(mods.shift),
            Key::Home => edit.text.home(mods.shift),
            Key::End => edit.text.end(mods.shift),
            Key::Backspace => edit.text.backspace(),
            Key::Delete => edit.text.delete(),
            Key::Letter('a') if mods.ctrl => edit.text.select_all(),
            Key::Space | Key::PageUp | Key::PageDown | Key::F1 | Key::Letter(_) => {}
        }
        Vec::new()
    }

    fn command_key(&mut self, state: &AppState, key: Key, mods: Mods) -> Vec<UiAction> {
        let page = self.scroll_area.view.map_or(0.0, |v| v.h * 0.9);
        let focused = self.focus.clone().filter(|_| self.focus_visible);
        let by = if mods.shift { 10 } else { 1 };
        let direction = match key {
            Key::Up | Key::Right => 1,
            Key::Down | Key::Left => -1,
            _ => 0,
        };
        if direction != 0 {
            match focused.as_ref().or(self.focus.as_ref()) {
                Some(Target::ReplayBar) => {
                    // The bar grows to the left, so left means longer.
                    let longer = matches!(key, Key::Up | Key::Left);
                    self.nudge_length(state, if longer { by } else { -by });
                    return Vec::new();
                }
                Some(&Target::Volume(source)) => return self.step_volume(state, source, direction),
                Some(&Target::Field(field)) => return self.step(state, field, direction * by),
                Some(target @ Target::Menu(_)) if key == Key::Down => {
                    return self.activate(state, target.clone());
                }
                _ => {}
            }
        }
        match key {
            Key::Tab => self.move_focus(state, mods.shift),
            Key::Enter | Key::Space if focused.is_some() => {
                return focused.map_or_else(Vec::new, |t| self.activate(state, t));
            }
            Key::Escape => return self.back(state),
            Key::F1 => self.show_shortcuts(),
            Key::Up => self.set_scroll(self.scroll_y() - 48.0),
            Key::Down => self.set_scroll(self.scroll_y() + 48.0),
            Key::PageUp => self.set_scroll(self.scroll_y() - page),
            Key::PageDown => self.set_scroll(self.scroll_y() + page),
            Key::Home => self.set_scroll(0.0),
            Key::End => self.set_scroll(f32::MAX),
            _ if mods.ctrl || mods.other => {}
            Key::Space => return vec![UiAction::ToggleArm],
            Key::Letter('s') => {
                let seconds = self.selected_seconds(state);
                return self.activate(state, Target::Act(UiAction::SaveReplay(seconds)));
            }
            Key::Letter('r') => return vec![UiAction::ToggleRecord],
            Key::Letter('m') => return vec![UiAction::ToggleMicAudio],
            Key::Letter('o') => return vec![UiAction::OpenClipsFolder],
            _ => {}
        }
        Vec::new()
    }

    fn back(&mut self, state: &AppState) -> Vec<UiAction> {
        if self.focus_visible {
            self.focus = None;
            self.focus_visible = false;
        } else if self.tab == Tab::Settings {
            self.show_clips();
        } else if self.selection.is_some() {
            self.selection = None;
        } else if state.mode == RecorderMode::Idle {
            return vec![UiAction::Quit];
        }
        Vec::new()
    }

    fn nudge_length(&mut self, state: &AppState, by: i32) {
        let ready = ready_seconds(state);
        if ready == 0 {
            return;
        }
        let current = self.selected_seconds(state).unwrap_or(ready) as i32;
        let next = (current + by).clamp(1, ready as i32) as u32;
        self.selection = (next < ready).then_some(next);
    }

    fn move_focus(&mut self, state: &AppState, backwards: bool) {
        let mut stops: Vec<(u8, usize)> = self
            .zones
            .iter()
            .enumerate()
            .filter(|(_, z)| z.focusable)
            .map(|(i, z)| (z.group, i))
            .collect();
        stops.sort_unstable();
        if stops.is_empty() {
            return;
        }
        let current = self.focus.as_ref().and_then(|focus| {
            stops
                .iter()
                .position(|&(_, i)| same_control(&self.zones[i].target, focus))
        });
        let len = stops.len();
        let next = match (current, backwards) {
            (Some(i), false) => (i + 1) % len,
            (Some(i), true) => (i + len - 1) % len,
            (None, false) => 0,
            (None, true) => len - 1,
        };
        let zone = self.zones[stops[next].1].clone();
        self.reveal(zone.full, zone.group);
        self.focus_visible = true;
        if let Target::Field(field) = zone.target {
            self.edit_field(state, field);
        } else {
            self.focus = Some(zone.target);
        }
    }

    fn reveal(&mut self, rect: Rect, group: u8) {
        const MARGIN: f32 = 12.0;
        if group != crate::view::GROUP_CONTENT {
            return;
        }
        if let Some(view) = self.scroll_area.view {
            if rect.y < view.y + MARGIN {
                self.set_scroll(self.scroll_y() - (view.y + MARGIN - rect.y));
            } else if rect.bottom() > view.bottom() - MARGIN {
                self.set_scroll(self.scroll_y() + rect.bottom() - (view.bottom() - MARGIN));
            }
        }
    }
}

/// Buttons whose action carries a live value are still the same button after it changes.
pub(crate) fn same_control(a: &Target, b: &Target) -> bool {
    matches!(
        (a, b),
        (
            Target::Act(UiAction::SaveReplay(_)),
            Target::Act(UiAction::SaveReplay(_))
        )
    ) || a == b
}

fn cancel_capture(state: &AppState) -> Vec<UiAction> {
    if state.recording_hotkey.is_some() {
        vec![UiAction::CancelHotkeyCapture]
    } else {
        Vec::new()
    }
}

fn set_volume(source: AudioSource, pct: u8) -> UiAction {
    match source {
        AudioSource::Desktop => UiAction::SetDesktopVolumePct(pct),
        AudioSource::Mic => UiAction::SetMicVolumePct(pct),
    }
}

fn parse_field(
    state: &AppState,
    field: Field,
    text: &str,
) -> Result<(UiAction, Option<String>), String> {
    Ok(match field {
        Field::Bitrate => {
            let e = settings::parse_bitrate(text)?;
            (UiAction::SetBitrateKbps(e.value), e.note)
        }
        Field::Resolution => {
            let e = settings::parse_resolution(text, state.draft_screen())?;
            (UiAction::SetResolution(e.value), e.note)
        }
        Field::Fps => {
            let e = settings::parse_fps(text)?;
            (UiAction::SetFps(e.value), e.note)
        }
        Field::ReplayLength => {
            let e = settings::parse_replay_length(text)?;
            (UiAction::SetReplaySeconds(e.value), e.note)
        }
        Field::DesktopVolume => {
            let e = settings::parse_volume(text)?;
            (UiAction::SetDesktopVolumePct(e.value), e.note)
        }
        Field::MicVolume => {
            let e = settings::parse_volume(text)?;
            (UiAction::SetMicVolumePct(e.value), e.note)
        }
    })
}

pub(crate) fn scrollbar_length(area: &ScrollArea) -> f32 {
    area.view.map_or(0.0, |v| {
        (v.h * v.h / area.content.max(1.0)).clamp(28.0_f32.min(v.h), v.h)
    })
}

pub(crate) fn scrollbar_thumb(area: &ScrollArea, scroll: f32) -> Rect {
    let Some(view) = area.view else {
        return Rect::new(0.0, 0.0, 0.0, 0.0);
    };
    let len = scrollbar_length(area);
    let t = scroll / area.max().max(1.0);
    Rect::new(view.right() - 8.0, view.y + (view.h - len) * t, 5.0, len)
}

pub(crate) fn menu_entries(state: &AppState, kind: MenuKind) -> Vec<MenuEntry> {
    match kind {
        MenuKind::Display => {
            let describe = |d: &rhea_core::DisplayInfo| {
                format!("{} × {}, {} Hz", d.width, d.height, d.refresh_hz)
            };
            let mut out = vec![MenuEntry {
                title: "Main display".into(),
                detail: state.display(None).map_or_else(String::new, |d| {
                    format!("{}, {}. Follows your system.", d.name, describe(d))
                }),
                selected: state.draft.display_id.is_none(),
                action: UiAction::SelectDisplay(None),
            }];
            out.extend(state.probe.displays.iter().map(|d| MenuEntry {
                title: d.name.clone(),
                detail: describe(d),
                selected: state.draft.display_id.as_deref() == Some(d.id.as_str()),
                action: UiAction::SelectDisplay(Some(d.id.clone())),
            }));
            out
        }
        MenuKind::Gpu => {
            let display_gpu = state
                .display(state.draft.display_id.as_deref())
                .and_then(|d| d.adapter_id.clone());
            let name = state
                .probe
                .adapters
                .iter()
                .find(|a| Some(&a.id) == display_gpu.as_ref())
                .map(|a| a.name.clone());
            let mut out = vec![MenuEntry {
                title: "Automatic".into(),
                detail: name.map_or_else(
                    || "The card your display uses".into(),
                    |n| format!("{n}, the card your display uses"),
                ),
                selected: state.draft.gpu_preference == GpuPreference::Auto,
                action: UiAction::SelectGpu(GpuPreference::Auto),
            }];
            out.extend(state.probe.adapters.iter().map(|a| {
                let codecs: Vec<&str> = VideoCodec::ALL
                    .into_iter()
                    .filter(|c| {
                        state
                            .probe
                            .encoders
                            .iter()
                            .any(|e| e.codec == *c && e.adapter_id.as_ref() == Some(&a.id))
                    })
                    .map(VideoCodec::label)
                    .collect();
                let mut detail = if codecs.is_empty() {
                    "No video encoder found".to_string()
                } else {
                    codecs.join(", ")
                };
                if display_gpu.as_ref().is_some_and(|id| *id != a.id) {
                    detail.push_str(". Slower: frames are copied between cards");
                }
                let choice = GpuPreference::Adapter(a.id.clone());
                MenuEntry {
                    title: a.name.clone(),
                    detail,
                    selected: state.draft.gpu_preference == choice,
                    action: UiAction::SelectGpu(choice),
                }
            }));
            out
        }
        MenuKind::DesktopDevice => device_entries(
            &state.probe.audio_outputs,
            state.config.desktop_audio_device_id.as_deref(),
            UiAction::SelectDesktopAudioDevice,
        ),
        MenuKind::MicDevice => device_entries(
            &state.probe.audio_inputs,
            state.config.mic_device_id.as_deref(),
            UiAction::SelectMicDevice,
        ),
    }
}

fn device_entries(
    devices: &[rhea_core::AudioDeviceInfo],
    selected: Option<&str>,
    action: fn(Option<String>) -> UiAction,
) -> Vec<MenuEntry> {
    let default = devices.iter().find(|d| d.is_default);
    let mut out = vec![MenuEntry {
        title: "System default".into(),
        detail: default.map_or_else(String::new, |d| d.name.clone()),
        selected: selected.is_none(),
        action: action(None),
    }];
    out.extend(devices.iter().map(|d| MenuEntry {
        title: d.name.clone(),
        detail: String::new(),
        selected: selected == Some(d.id.as_str()),
        action: action(Some(d.id.clone())),
    }));
    out
}
