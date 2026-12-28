//! Everything the Windows and Linux windows share: input, settings, clips and capture control.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

use rhea_core::config::default_config_path;
use rhea_core::{
    AppState, ClipLibrary, GpuVendor, HotkeyBinding, HotkeyKey, HotkeyModifiers, HotkeySlot,
    PendingDelete, ProbeReport, RecorderMode, RheaConfig, ThemeMode, UiAction, diag,
};
use rhea_encode::{CaptureEngine, local_secs};
use rhea_ui::{InputEvent, Key, Mods, Section, Tab, Ui};

use crate::debug_report;

const UNDO_WINDOW: Duration = Duration::from_secs(7);
const COPIED_FLASH: Duration = Duration::from_millis(1_400);
const SAVED_FLASH: Duration = Duration::from_millis(1_600);
const JUST_SAVED: Duration = Duration::from_secs(60);
const METER_REFRESH: Duration = Duration::from_millis(80);
const STATUS_REFRESH: Duration = Duration::from_millis(250);
const MAX_NAME_CHARS: usize = 100;

/// Operating system services. Each may block, so they run on their own thread.
#[derive(Clone, Copy)]
pub struct Desktop {
    pub open: fn(&Path) -> Result<(), String>,
    pub reveal: fn(&Path) -> Result<(), String>,
    pub trash: fn(&Path) -> Result<(), String>,
    pub pick_folder: fn(&Path) -> Result<Option<PathBuf>, String>,
    pub paste: fn() -> Option<String>,
    /// Plays the save sound, or the failure sound for `false`.
    pub play: fn(bool),
}

/// Work that needs the window itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    CopyFile(PathBuf),
    HotkeysChanged,
    ThemeChanged,
    Quit,
}

enum Reply {
    Trashed(PathBuf, Result<(), String>),
    Folder(Result<Option<PathBuf>, String>),
    Paste(String),
    Failed(String),
}

/// A key pressed while a new shortcut is being recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapturePress {
    Cancel,
    Erase,
    Key(HotkeyKey, HotkeyModifiers),
}

#[derive(Default)]
struct Timers {
    delete: Option<Instant>,
    copied: Option<Instant>,
    flash: Option<Instant>,
    just_saved: Option<Instant>,
}

pub struct App {
    pub state: AppState,
    pub ui: Ui,
    pub dirty: bool,
    engine: CaptureEngine,
    desktop: Desktop,
    config_path: PathBuf,
    effects: Vec<Effect>,
    timers: Timers,
    /// When the live numbers and meters were last read.
    refreshed: Option<Instant>,
    /// Clips on their way to the trash, hidden until the folder is read again.
    trashing: Vec<PathBuf>,
    /// The latest problem outside the capture engine, shown until dismissed.
    message: Option<String>,
    unsaved_config: bool,
    focused: bool,
    picking_folder: bool,
    quitting: bool,
    replies: (Sender<Reply>, Receiver<Reply>),
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl App {
    pub fn new(
        os_theme: ThemeMode,
        config: RheaConfig,
        probe: ProbeReport,
        desktop: Desktop,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let engine = CaptureEngine::new(config.clone(), &probe);
        let state = AppState::new(config.theme.resolve(os_theme), config, probe);
        let mut app = Self {
            state,
            ui: Ui::default(),
            dirty: true,
            engine,
            desktop,
            config_path: default_config_path(),
            effects: Vec::new(),
            timers: Timers::default(),
            refreshed: None,
            trashing: Vec::new(),
            message: None,
            unsaved_config: false,
            focused: false,
            picking_folder: false,
            quitting: false,
            replies: channel(),
            wake,
        };
        app.engine.refresh_library();
        app.sync();
        app
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    pub fn input(&mut self, event: InputEvent) {
        let now = Instant::now();
        self.update_clock();
        if self.ui.is_editing()
            && let InputEvent::Key(Key::Letter('v'), Mods { ctrl: true, .. }) = event
        {
            let paste = self.desktop.paste;
            self.in_background(move || paste().map(Reply::Paste));
            return;
        }
        for action in self.ui.handle(&self.state, event) {
            self.act_at(action, now);
        }
        self.save_config_if_needed();
        self.dirty = true;
    }

    /// A key press. A held key repeats only while typing or moving around.
    pub fn key(&mut self, key: Key, mods: Mods, repeated: bool) {
        let moves = matches!(
            key,
            Key::Left | Key::Right | Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Tab
        );
        if !repeated || moves || self.ui.is_editing() {
            self.input(InputEvent::Key(key, mods));
        }
    }

    pub fn act(&mut self, action: UiAction) {
        self.update_clock();
        self.act_at(action, Instant::now());
        self.save_config_if_needed();
        self.dirty = true;
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        if !focused {
            self.input(InputEvent::FocusLost);
            if self.state.recording_hotkey.is_some() {
                self.act(UiAction::CancelHotkeyCapture);
            }
        }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn os_theme_changed(&mut self, os_theme: ThemeMode) {
        self.set_theme(self.state.config.theme.resolve(os_theme));
    }

    fn set_theme(&mut self, theme: ThemeMode) {
        if self.state.theme != theme {
            self.state.theme = theme;
            self.effects.push(Effect::ThemeChanged);
            self.dirty = true;
        }
    }

    pub fn report(&mut self, message: impl Into<String>) {
        self.message = Some(message.into());
        self.sync();
        self.dirty = true;
    }

    pub fn slot_action(slot: HotkeySlot) -> UiAction {
        match slot {
            HotkeySlot::ToggleArm => UiAction::ToggleArm,
            HotkeySlot::SaveReplay => UiAction::SaveReplay(None),
            HotkeySlot::ToggleRecord => UiAction::ToggleRecord,
            HotkeySlot::ToggleMic => UiAction::ToggleMicAudio,
        }
    }

    pub fn capture_key(&mut self, press: CapturePress) {
        let Some(slot) = self.state.recording_hotkey else {
            return;
        };
        match press {
            CapturePress::Cancel => self.act(UiAction::CancelHotkeyCapture),
            CapturePress::Erase => self.act(UiAction::SetHotkey(slot, None)),
            CapturePress::Key(key, mods) => {
                let binding = HotkeyBinding::new(mods, key);
                let taken = HotkeySlot::ALL
                    .into_iter()
                    .find(|&s| s != slot && self.state.config.hotkeys.get(s) == Some(binding));
                let label = binding.format_label();
                if let Some(other) = taken {
                    self.state.hotkey_error = Some(format!(
                        "{label} is already used for “{}”. Press other keys.",
                        other.label()
                    ));
                } else if !binding.is_valid_global() {
                    self.state.hotkey_error = Some(format!(
                        "{label} alone would get in the way of typing. Add Ctrl, Alt or Win."
                    ));
                } else {
                    self.act(UiAction::SetHotkey(slot, Some(binding)));
                }
                self.dirty = true;
            }
        }
    }

    fn act_at(&mut self, action: UiAction, now: Instant) {
        match action {
            UiAction::ToggleArm => match self.state.mode {
                RecorderMode::Idle => self.set_mode(RecorderMode::Armed),
                RecorderMode::Armed => self.set_mode(RecorderMode::Idle),
                RecorderMode::Recording | RecorderMode::Flushing => {}
            },
            UiAction::ToggleRecord => match self.state.mode {
                RecorderMode::Recording if self.state.replay_on => {
                    self.set_mode(RecorderMode::Armed);
                }
                RecorderMode::Recording => self.set_mode(RecorderMode::Idle),
                RecorderMode::Idle | RecorderMode::Armed => self.set_mode(RecorderMode::Recording),
                RecorderMode::Flushing => {}
            },
            UiAction::SaveReplay(seconds) => {
                self.save_replay(seconds, now);
            }
            UiAction::SaveThenApply => {
                if self.save_replay(None, now) {
                    self.change_config(UiAction::ApplyPending);
                }
            }
            UiAction::OpenClipsFolder => {
                let dir = self.state.config.output_dir.clone();
                if let Err(e) = std::fs::create_dir_all(&dir) {
                    self.report(format!("Could not open {}: {e}", dir.display()));
                } else {
                    self.run(self.desktop.open, dir);
                }
            }
            UiAction::OpenClip(path) => self.run(self.desktop.open, path),
            UiAction::RevealClip(path) => self.run(self.desktop.reveal, path),
            UiAction::CopyClip(path) => {
                self.effects.push(Effect::CopyFile(path.clone()));
                self.state.just_copied = Some(path);
                self.timers.copied = Some(now + COPIED_FLASH);
            }
            UiAction::RenameClip(path, name) => match rename_clip(&path, &name) {
                Ok(renamed) => {
                    for known in [&mut self.state.just_saved, &mut self.state.just_copied] {
                        if known.as_ref() == Some(&path) {
                            *known = Some(renamed.clone());
                        }
                    }
                    self.engine.refresh_library();
                    self.sync();
                }
                Err(e) => self.report(e),
            },
            UiAction::DeleteClip(path) => {
                self.trash_pending();
                let title = self
                    .state
                    .library
                    .clips
                    .iter()
                    .find(|c| c.path == path)
                    .map(|c| c.title(self.state.now_local_secs))
                    .unwrap_or_default();
                self.state.pending_delete = Some(PendingDelete { path, title });
                self.timers.delete = Some(now + UNDO_WINDOW);
            }
            UiAction::UndoDelete => {
                self.state.pending_delete = None;
                self.timers.delete = None;
            }
            UiAction::ChooseOutputDir => {
                if !self.picking_folder {
                    self.picking_folder = true;
                    let pick = self.desktop.pick_folder;
                    let start = self.state.config.output_dir.clone();
                    self.in_background(move || Some(Reply::Folder(pick(&start))));
                }
            }
            UiAction::SaveDebugReport => {
                self.state.apply_action(UiAction::SaveDebugReport);
                match debug_report::save(&self.state.config, &self.state.probe) {
                    Ok(path) => self.run(self.desktop.reveal, path),
                    Err(e) => self.report(e),
                }
            }
            UiAction::DismissNotice => {
                let showed_message = !self.state.previous_run_crashed;
                self.state.apply_action(UiAction::DismissNotice);
                if showed_message {
                    self.message = None;
                    self.engine.clear_message();
                }
            }
            UiAction::StartHotkeyCapture(_)
            | UiAction::CancelHotkeyCapture
            | UiAction::SetHotkey(..)
            | UiAction::ResetHotkeys => {
                self.change_config(action);
                self.effects.push(Effect::HotkeysChanged);
            }
            UiAction::SetTheme(preference) => {
                self.change_config(action);
                self.set_theme(preference.resolve(crate::theme_os::detect_os_theme()));
            }
            UiAction::Quit => {
                self.shut_down();
                self.effects.push(Effect::Quit);
            }
            other => self.change_config(other),
        }
    }

    fn change_config(&mut self, action: UiAction) {
        let before = self.state.config.clone();
        self.state.apply_action(action);
        self.config_changed_from(&before);
    }

    fn config_changed_from(&mut self, before: &RheaConfig) {
        if self.state.config != *before {
            diag::set_debug(self.state.config.debug_mode);
            self.engine.update_config(self.state.config.clone());
            self.unsaved_config = true;
            self.sync();
        }
    }

    fn commit_draft(&mut self) {
        if self.state.has_pending() {
            let before = self.state.config.clone();
            self.state.commit_draft();
            self.config_changed_from(&before);
        }
    }

    fn save_config_if_needed(&mut self) {
        if !self.unsaved_config || self.ui.is_dragging() {
            return;
        }
        self.unsaved_config = false;
        let written = self
            .config_path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&self.config_path, self.state.config.to_toml()));
        if let Err(e) = written {
            self.report(format!("Your settings could not be saved: {e}"));
        }
    }

    pub fn set_mode(&mut self, mode: RecorderMode) {
        let was_recording = self.state.mode == RecorderMode::Recording;
        self.message = None;
        self.engine.set_mode(mode);
        self.state.mode = mode;
        match mode {
            RecorderMode::Armed => self.state.replay_on = true,
            RecorderMode::Idle => self.state.replay_on = false,
            RecorderMode::Recording | RecorderMode::Flushing => {}
        }
        self.sync();
        if was_recording || mode == RecorderMode::Idle {
            self.commit_draft();
        }
    }

    fn save_replay(&mut self, seconds: Option<u32>, now: Instant) -> bool {
        let saved = self.engine.save_replay(seconds);
        let ok = saved.is_ok();
        self.message = None;
        match saved {
            Ok(path) => self.show_saved(path, now),
            Err(e) => self.message = Some(e),
        }
        if self.state.config.save_chime {
            let play = self.desktop.play;
            self.in_background(move || {
                play(ok);
                None
            });
        }
        self.sync();
        ok
    }

    fn show_saved(&mut self, path: PathBuf, now: Instant) {
        self.state.just_saved = Some(path);
        self.state.saved_flash = true;
        self.timers.flash = Some(now + SAVED_FLASH);
        self.timers.just_saved = Some(now + JUST_SAVED);
    }

    /// Releases capture before the computer sleeps.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn system_sleep(&mut self) {
        if self.engine.stop_for_sleep() {
            self.sync();
            self.dirty = true;
        }
    }

    fn sync(&mut self) {
        let was_recording = self.state.mode == RecorderMode::Recording;
        let snapshot = self.engine.snapshot_ui();
        let old = std::mem::replace(&mut self.state.stats, snapshot.stats);
        let stats = &mut self.state.stats;
        if stats.active_vendor == GpuVendor::Other(0) {
            stats.active_vendor = old.active_vendor;
            stats.active_encoder_label = old.active_encoder_label;
            stats.zero_copy = old.zero_copy;
        }
        if stats.last_status_message.is_none() {
            stats.last_status_message.clone_from(&self.message);
        }
        self.state.mode = snapshot.mode;
        if snapshot.mode == RecorderMode::Idle {
            self.state.replay_on = false;
        }
        self.state.library = self.without_trashed(snapshot.library);
        if let Some(path) = snapshot.finished_recording {
            self.show_saved(path, Instant::now());
        }
        if was_recording && snapshot.mode != RecorderMode::Recording {
            self.commit_draft();
        }
    }

    fn without_trashed(&self, library: Arc<ClipLibrary>) -> Arc<ClipLibrary> {
        if self.trashing.is_empty() {
            return library;
        }
        let mut shown = ClipLibrary::clone(&library);
        for path in &self.trashing {
            if let Some(i) = shown.clips.iter().position(|c| &c.path == path) {
                let gone = shown.clips.remove(i);
                shown.total_count = shown.total_count.saturating_sub(1);
                shown.total_bytes = shown.total_bytes.saturating_sub(gone.size_bytes);
            }
        }
        Arc::new(shown)
    }

    fn trash_pending(&mut self) {
        self.timers.delete = None;
        if let Some(gone) = self.state.pending_delete.take() {
            self.trashing.push(gone.path.clone());
            let trash = self.desktop.trash;
            self.in_background(move || {
                let result = trash(&gone.path);
                Some(Reply::Trashed(gone.path, result))
            });
            self.sync();
        }
    }

    fn run(&self, service: fn(&Path) -> Result<(), String>, path: PathBuf) {
        self.in_background(move || service(&path).err().map(Reply::Failed));
    }

    fn in_background(&self, work: impl FnOnce() -> Option<Reply> + Send + 'static) {
        let sender = self.replies.0.clone();
        let wake = Arc::clone(&self.wake);
        std::thread::spawn(move || {
            if let Some(reply) = work()
                && sender.send(reply).is_ok()
            {
                wake();
            }
        });
    }

    fn receive_replies(&mut self) {
        while let Ok(reply) = self.replies.1.try_recv() {
            self.dirty = true;
            match reply {
                Reply::Trashed(path, result) => {
                    self.engine.refresh_library();
                    self.trashing.retain(|p| *p != path);
                    self.sync();
                    if let Err(e) = result {
                        self.report(format!("The clip was not deleted: {e}"));
                    }
                }
                Reply::Folder(result) => {
                    self.picking_folder = false;
                    match result {
                        Ok(Some(dir)) => self.act(UiAction::SetOutputDir(dir)),
                        Ok(None) => {}
                        Err(e) => self.report(e),
                    }
                }
                Reply::Paste(text) => {
                    if self.ui.is_editing() {
                        for ch in text.trim().chars().filter(|c| !c.is_control()).take(200) {
                            self.input(InputEvent::Text(ch));
                        }
                    }
                }
                Reply::Failed(e) => self.report(e),
            }
        }
    }

    /// Runs whatever is due. Call after every wake-up.
    pub fn tick(&mut self, now: Instant) {
        self.receive_replies();
        let due = |timer: &mut Option<Instant>| {
            let due = timer.is_some_and(|at| now >= at);
            if due {
                *timer = None;
            }
            due
        };
        if due(&mut self.timers.delete) {
            self.trash_pending();
            self.dirty = true;
        }
        if due(&mut self.timers.copied) {
            self.state.just_copied = None;
            self.dirty = true;
        }
        if due(&mut self.timers.flash) {
            self.state.saved_flash = false;
            self.dirty = true;
        }
        if due(&mut self.timers.just_saved) {
            self.state.just_saved = None;
            self.dirty = true;
        }
        if self.refresh_in(now).is_some_and(|wait| wait.is_zero()) {
            self.refreshed = Some(now);
            self.update_clock();
            self.sync();
            self.dirty = true;
        }
        self.save_config_if_needed();
    }

    /// Time until the live numbers are due for another look, while capture runs.
    fn refresh_in(&self, now: Instant) -> Option<Duration> {
        if !self.state.mode.is_active() {
            return None;
        }
        let shows_meters = match self.ui.tab {
            Tab::Clips => true,
            Tab::Settings => self.ui.section == Section::Audio,
        };
        let every = if self.focused && shows_meters {
            METER_REFRESH
        } else {
            STATUS_REFRESH
        };
        Some(self.refreshed.map_or(Duration::ZERO, |at| {
            (at + every).saturating_duration_since(now)
        }))
    }

    /// How long the window may sleep, or `None` while nothing changes on its own.
    pub fn next_wakeup(&self, now: Instant) -> Option<Duration> {
        [
            self.timers.delete,
            self.timers.copied,
            self.timers.flash,
            self.timers.just_saved,
        ]
        .into_iter()
        .flatten()
        .map(|at| at.saturating_duration_since(now))
        .chain(self.refresh_in(now))
        .min()
    }

    fn update_clock(&mut self) {
        self.state.now_local_secs = local_secs(SystemTime::now());
    }

    /// Stops capture and finishes everything still waiting. Safe to call twice.
    pub fn shut_down(&mut self) {
        if std::mem::replace(&mut self.quitting, true) {
            return;
        }
        for action in self.ui.handle(&self.state, InputEvent::FocusLost) {
            self.act_at(action, Instant::now());
        }
        self.engine.shutdown();
        if self.state.has_pending() {
            self.state.commit_draft();
            self.unsaved_config = true;
        }
        self.save_config_if_needed();
        if let Some(gone) = self.state.pending_delete.take()
            && let Err(e) = (self.desktop.trash)(&gone.path)
        {
            diag::log(format!("could not trash a clip while closing: {e}"));
        }
    }

    #[cfg_attr(windows, allow(dead_code))]
    pub fn status_json(&mut self) -> String {
        self.sync();
        let stats = &self.state.stats;
        format!(
            "{{\"mode\":\"{}\",\"fps\":{:.1},\"buffer_used_bytes\":{},\"buffer_cap_bytes\":{},\"encoder\":\"{}\"}}\n",
            self.state.mode.badge_label(),
            stats.fps,
            stats.buffer_used_bytes,
            stats.buffer_cap_bytes,
            rhea_core::gpu::json_escape(&stats.active_encoder_label)
        )
    }
}

/// Turns typed text into a file name every system accepts.
fn safe_file_stem(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) { '-' } else { c })
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    let stem = cleaned
        .trim_matches(|c: char| c.is_whitespace() || c == '.')
        .to_string();
    let device = stem.split('.').next().unwrap_or("").to_ascii_uppercase();
    let numbered = device.len() == 4
        && (device.starts_with("COM") || device.starts_with("LPT"))
        && device.ends_with(|c: char| c.is_ascii_digit());
    if numbered || matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        format!("_{stem}")
    } else {
        stem
    }
}

/// Renames a clip on disk and returns its new path. An empty name changes nothing.
fn rename_clip(path: &Path, name: &str) -> Result<PathBuf, String> {
    let stem = safe_file_stem(name);
    let current = path.file_stem().unwrap_or_default().to_string_lossy();
    if stem.is_empty() || stem == current {
        return Ok(path.to_path_buf());
    }
    let extension = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let only_case_differs = stem.to_lowercase() == current.to_lowercase();
    let mut target = path.with_file_name(format!("{stem}{extension}"));
    let mut n = 2;
    while !only_case_differs && target.exists() {
        target = path.with_file_name(format!("{stem} ({n}){extension}"));
        n += 1;
    }
    std::fs::rename(path, &target).map_err(|e| format!("Could not rename the clip: {e}"))?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use rhea_core::Field;
    use rhea_ui::Target;

    use super::*;

    fn delete(path: &Path) -> Result<(), String> {
        std::fs::remove_file(path).map_err(|e| e.to_string())
    }

    const STUB: Desktop = Desktop {
        open: |_| Ok(()),
        reveal: |_| Ok(()),
        trash: delete,
        pick_folder: |start| Ok(Some(start.join("picked"))),
        paste: || Some("42\n".into()),
        play: |_| {},
    };

    /// An app over a throwaway folder that is removed afterwards.
    struct Fixture {
        app: App,
        dir: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "rhea-app-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            for name in ["Ace.mp4", "Clutch.mp4"] {
                std::fs::write(dir.join(name), [0_u8; 64]).unwrap();
            }
            let config = RheaConfig {
                output_dir: dir.clone(),
                ..RheaConfig::default()
            };
            let mut app = App::new(
                ThemeMode::Dark,
                config,
                ProbeReport::default(),
                STUB,
                Arc::new(|| {}),
            );
            app.config_path = dir.join("config.toml");
            Self { app, dir }
        }

        fn wait_until(&mut self, done: impl Fn(&App) -> bool) {
            for _ in 0..500 {
                self.app.tick(Instant::now());
                if done(&self.app) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("timed out");
        }

        fn names(&self) -> Vec<String> {
            let clips = &self.app.state.library.clips;
            let mut names: Vec<_> = clips.iter().map(|c| c.file_name.clone()).collect();
            names.sort();
            names
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn typed_names_become_safe_file_names() {
        for (typed, stem) in [
            ("  Ace on Ascent ", "Ace on Ascent"),
            ("1v3: what?!", "1v3- what-!"),
            ("../../etc", "-..-etc"),
            ("con", "_con"),
            ("COM1.old", "_COM1.old"),
            ("Common", "Common"),
            ("...", ""),
        ] {
            assert_eq!(safe_file_stem(typed), stem);
        }
    }

    #[test]
    fn renaming_never_replaces_another_clip() {
        let mut f = Fixture::new();
        let ace = f.dir.join("Ace.mp4");
        f.app.act(UiAction::RenameClip(ace, "Clutch".into()));
        assert_eq!(f.names(), ["Clutch (2).mp4", "Clutch.mp4"]);
        let clutch = f.dir.join("Clutch.mp4");
        f.app.act(UiAction::RenameClip(clutch, "  ".into()));
        assert_eq!(f.names(), ["Clutch (2).mp4", "Clutch.mp4"]);
        assert_eq!(f.app.state.stats.last_status_message, None);
    }

    #[test]
    fn a_deleted_clip_can_be_brought_back_until_the_undo_window_ends() {
        let mut f = Fixture::new();
        let ace = f.dir.join("Ace.mp4");
        f.app.act(UiAction::DeleteClip(ace.clone()));
        f.app.act(UiAction::UndoDelete);
        f.app.tick(Instant::now() + UNDO_WINDOW * 2);
        assert!(ace.exists());

        f.app.act(UiAction::DeleteClip(ace.clone()));
        assert!(ace.exists());
        assert!(f.app.next_wakeup(Instant::now()).unwrap() <= UNDO_WINDOW);
        f.app.tick(Instant::now() + UNDO_WINDOW * 2);
        assert_eq!(f.names(), ["Clutch.mp4"]);
        f.wait_until(|app| app.trashing.is_empty());
        assert!(!ace.exists());
        assert_eq!(f.names(), ["Clutch.mp4"]);
    }

    #[test]
    fn quitting_finishes_a_pending_delete() {
        let mut f = Fixture::new();
        let ace = f.dir.join("Ace.mp4");
        f.app.act(UiAction::DeleteClip(ace.clone()));
        f.app.act(UiAction::Quit);
        assert!(!ace.exists());
        assert_eq!(f.app.take_effects(), [Effect::Quit]);
    }

    #[test]
    fn settings_are_written_when_they_change() {
        let mut f = Fixture::new();
        f.app.act(UiAction::ToggleMicAudio);
        let saved = RheaConfig::from_toml(&std::fs::read_to_string(&f.app.config_path).unwrap());
        assert_eq!(saved, f.app.state.config);
    }

    #[test]
    fn choosing_a_folder_shows_its_clips() {
        let mut f = Fixture::new();
        std::fs::create_dir(f.dir.join("picked")).unwrap();
        f.app.act(UiAction::ChooseOutputDir);
        f.wait_until(|app| !app.picking_folder);
        assert!(f.app.state.config.output_dir.ends_with("picked"));
        assert!(f.names().is_empty());
    }

    #[test]
    fn text_can_be_pasted_into_a_field() {
        let mut f = Fixture::new();
        let mut pixels = tiny_skia::Pixmap::new(728, 612).unwrap();
        f.app.ui.go_to(Section::Video);
        rhea_ui::render_ui(&mut pixels, &f.app.state, &mut f.app.ui, 1.0);
        let (x, y) = f.app.ui.center_of(&Target::Field(Field::Bitrate)).unwrap();
        f.app.input(InputEvent::PointerDown(x, y));
        f.app.input(InputEvent::PointerUp);
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        f.app.input(InputEvent::Key(Key::Letter('v'), ctrl));
        std::thread::sleep(Duration::from_millis(100));
        f.app.tick(Instant::now());
        f.app.input(InputEvent::Key(Key::Enter, Mods::default()));
        assert_eq!(f.app.state.config.bitrate_kbps, 42_000);
    }

    #[test]
    fn a_shortcut_cannot_be_used_twice_or_block_typing() {
        let mut f = Fixture::new();
        f.app
            .act(UiAction::StartHotkeyCapture(HotkeySlot::ToggleArm));
        f.app.capture_key(CapturePress::Key(
            HotkeyKey::Letter('M'),
            HotkeyModifiers::ALT,
        ));
        let error = f.app.state.hotkey_error.clone().unwrap();
        assert!(error.contains("Mute or unmute mic"), "{error}");
        f.app.capture_key(CapturePress::Key(
            HotkeyKey::Letter('K'),
            HotkeyModifiers::NONE,
        ));
        assert!(f.app.state.hotkey_error.is_some());
        assert_eq!(f.app.state.recording_hotkey, Some(HotkeySlot::ToggleArm));

        f.app.capture_key(CapturePress::Erase);
        assert_eq!(f.app.state.config.hotkeys.get(HotkeySlot::ToggleArm), None);
        assert_eq!(f.app.state.recording_hotkey, None);
    }

    #[test]
    fn nothing_wakes_an_idle_window() {
        let f = Fixture::new();
        assert_eq!(f.app.next_wakeup(Instant::now()), None);
    }

    #[test]
    fn extra_wakeups_while_capturing_do_not_redraw() {
        let mut f = Fixture::new();
        f.app.state.mode = RecorderMode::Armed;
        let now = Instant::now();
        f.app.refreshed = Some(now);
        f.app.dirty = false;
        f.app.tick(now + STATUS_REFRESH / 2);
        assert!(!f.app.dirty);
        assert_eq!(f.app.next_wakeup(now), Some(STATUS_REFRESH));
        f.app.tick(now + STATUS_REFRESH);
        assert!(f.app.dirty);
    }

    #[test]
    fn a_failed_save_explains_itself_until_dismissed() {
        let mut f = Fixture::new();
        f.app.act(UiAction::SaveReplay(None));
        assert!(f.app.state.stats.last_status_message.is_some());
        f.app.tick(Instant::now());
        assert!(f.app.state.stats.last_status_message.is_some());
        f.app.act(UiAction::DismissNotice);
        f.app.tick(Instant::now());
        assert_eq!(f.app.state.stats.last_status_message, None);
    }
}
