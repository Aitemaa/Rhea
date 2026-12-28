use rhea_core::{
    AppState, Field, HotkeySlot, PendingDelete, RecorderMode, ThemeMode, UiAction, VideoCodec,
};
use tiny_skia::Pixmap;

use crate::demo::demo_state;
use crate::ui::same_control;
use crate::{
    AudioSource, Cursor, DEFAULT_HEIGHT, DEFAULT_WIDTH, InputEvent, Key, MIN_HEIGHT, MIN_WIDTH,
    MenuKind, Mods, Section, Tab, Target, Ui, Zone, render_ui,
};

/// A window without a platform: draws, clicks and applies actions like the real shells do.
struct Window {
    st: AppState,
    ui: Ui,
    pixels: Pixmap,
}

impl Window {
    fn new() -> Self {
        Self::with(demo_state(ThemeMode::Dark), (DEFAULT_WIDTH, DEFAULT_HEIGHT))
    }

    fn with(st: AppState, size: (u32, u32)) -> Self {
        let mut w = Self {
            st,
            ui: Ui::default(),
            pixels: Pixmap::new(size.0, size.1).unwrap(),
        };
        w.draw();
        w
    }

    fn draw(&mut self) {
        render_ui(&mut self.pixels, &self.st, &mut self.ui, 1.0);
    }

    fn send(&mut self, event: InputEvent) -> Vec<UiAction> {
        let actions = self.ui.handle(&self.st, event);
        for action in &actions {
            self.st.apply_action(action.clone());
        }
        self.draw();
        actions
    }

    fn find(&self, target: &Target) -> Option<Zone> {
        self.ui
            .zones
            .iter()
            .rfind(|z| same_control(&z.target, target))
            .cloned()
    }

    fn center(&self, target: &Target) -> (f32, f32) {
        self.ui
            .center_of(target)
            .unwrap_or_else(|| panic!("{target:?} is not on screen"))
    }

    fn click(&mut self, target: &Target) -> Vec<UiAction> {
        let (x, y) = self.center(target);
        self.click_at(x, y)
    }

    fn click_at(&mut self, x: f32, y: f32) -> Vec<UiAction> {
        self.send(InputEvent::PointerMove(x, y));
        let mut out = self.send(InputEvent::PointerDown(x, y));
        out.extend(self.send(InputEvent::PointerUp));
        out
    }

    fn key(&mut self, key: Key) -> Vec<UiAction> {
        self.send(InputEvent::Key(key, Mods::default()))
    }

    fn type_text(&mut self, text: &str) {
        for ch in text.chars() {
            self.send(InputEvent::Text(ch));
        }
    }

    fn note(&self) -> Option<&str> {
        self.ui.note.as_ref().map(|(_, text)| text.as_str())
    }
}

fn every_state() -> Vec<(&'static str, Window)> {
    let mut out = Vec::new();
    let mut add = |name, setup: &dyn Fn(&mut Window)| {
        let mut w = Window::new();
        setup(&mut w);
        w.draw();
        out.push((name, w));
    };
    add("clips", &|_| {});
    add("clips-less", &|w| w.ui.selection = Some(12));
    add("clips-off", &|w| w.st.mode = RecorderMode::Idle);
    add("clips-recording", &|w| {
        w.st.mode = RecorderMode::Recording;
        w.st.stats.recording_elapsed_secs = 3_734;
        w.st.stats.recording_bytes = 15_900_000_000;
        w.st.config.mic_enabled = false;
    });
    add("clips-saved", &|w| {
        let clips = w.st.library.clips.clone();
        w.st.just_saved = Some(clips[1].path.clone());
        w.st.just_copied = Some(clips[1].path.clone());
        w.st.pending_delete = Some(PendingDelete {
            path: clips[2].path.clone(),
            title: "Clutch 1v3".into(),
        });
        let (x, y) = w.center(&Target::StartRename(clips[0].path.clone()));
        w.click_at(x, y);
    });
    add("clips-empty", &|w| {
        w.st.library = Default::default();
        w.st.previous_run_crashed = true;
    });
    for (name, section) in [
        ("video", Section::Video),
        ("audio", Section::Audio),
        ("replay", Section::Replay),
        ("shortcuts", Section::Shortcuts),
        ("general", Section::General),
    ] {
        add(name, &|w| w.ui.go_to(section));
    }
    add("video-pending", &|w| {
        w.ui.go_to(Section::Video);
        w.draw();
        w.click(&Target::Field(Field::Bitrate));
        w.type_text("250");
        w.key(Key::Enter);
        w.click(&Target::Act(UiAction::SetCodec(VideoCodec::Av1)));
        w.click(&Target::Field(Field::Fps));
        w.type_text("300");
        w.key(Key::Tab);
    });
    add("video-recording", &|w| {
        w.ui.go_to(Section::Video);
        w.st.mode = RecorderMode::Recording;
        w.draw();
        w.click(&Target::Act(UiAction::SetFps(30)));
    });
    add("video-menu", &|w| {
        w.ui.go_to(Section::Video);
        w.draw();
        w.click(&Target::Menu(MenuKind::Gpu));
    });
    add("audio-menu", &|w| {
        w.ui.go_to(Section::Audio);
        w.draw();
        w.click(&Target::Menu(MenuKind::MicDevice));
    });
    add("shortcuts-capture", &|w| {
        w.ui.go_to(Section::Shortcuts);
        w.st.recording_hotkey = Some(HotkeySlot::ToggleArm);
        w.st.hotkey_error =
            Some("Alt+M is already used for “Mute or unmute mic”. Press other keys.".into());
    });
    out
}

fn check_every_state(theme: ThemeMode, size: (u32, u32)) {
    for (name, w) in every_state() {
        let mut w = Window {
            pixels: Pixmap::new(size.0, size.1).unwrap(),
            ..w
        };
        w.st.theme = theme;
        w.draw();
        w.draw();
        for zone in &w.ui.zones {
            let r = zone.rect;
            assert!(
                r.x >= -0.5
                    && r.right() <= size.0 as f32 + 0.5
                    && r.bottom() <= size.1 as f32 + 0.5,
                "{name} at {size:?}: {zone:?}"
            );
        }
    }
}

#[test]
fn every_state_stays_inside_the_window() {
    check_every_state(ThemeMode::Dark, (DEFAULT_WIDTH, DEFAULT_HEIGHT));
}

#[test]
fn every_state_stays_inside_the_smallest_window() {
    check_every_state(ThemeMode::Light, (MIN_WIDTH, MIN_HEIGHT));
}

fn on_page(section: Section) -> Window {
    let mut w = Window::new();
    w.ui.go_to(section);
    w.draw();
    w
}

fn act(action: UiAction) -> Target {
    Target::Act(action)
}

#[test]
fn any_bitrate_can_be_typed() {
    let mut w = on_page(Section::Video);
    w.st.mode = RecorderMode::Idle;
    w.click(&Target::Field(Field::Bitrate));
    w.type_text("27,5");
    assert_eq!(w.key(Key::Enter), [UiAction::SetBitrateKbps(27_500)]);
    assert_eq!(w.st.config.bitrate_kbps, 27_500);
    assert!(!w.ui.is_editing());
    assert_eq!(w.note(), None);
}

#[test]
fn clicking_away_keeps_what_was_typed_and_esc_drops_it() {
    let mut w = on_page(Section::Video);
    w.st.mode = RecorderMode::Idle;
    w.click(&Target::Field(Field::Bitrate));
    w.type_text("44");
    w.click(&Target::Section(Section::Replay));
    assert_eq!(w.st.config.bitrate_kbps, 44_000);

    w.click(&Target::Field(Field::ReplayLength));
    w.type_text("90");
    assert!(w.key(Key::Escape).is_empty());
    assert_eq!(w.st.config.replay_seconds, 30);
}

#[test]
fn out_of_range_values_are_adjusted_and_explained() {
    let mut w = on_page(Section::Video);
    w.st.mode = RecorderMode::Idle;
    w.click(&Target::Field(Field::Bitrate));
    w.type_text("500");
    w.key(Key::Enter);
    assert_eq!(w.st.config.bitrate_kbps, 80_000);
    assert!(w.note().is_some_and(|n| n.contains("80")), "{:?}", w.note());

    w.click(&Target::Field(Field::Bitrate));
    w.type_text("fast");
    assert!(w.key(Key::Enter).is_empty());
    assert_eq!(w.st.config.bitrate_kbps, 80_000);
    assert!(w.note().is_some());
}

#[test]
fn arrows_step_the_value_being_typed() {
    let mut w = on_page(Section::Video);
    w.st.mode = RecorderMode::Idle;
    w.click(&Target::Field(Field::Bitrate));
    w.type_text("40");
    w.key(Key::Up);
    assert_eq!(w.st.config.bitrate_kbps, 41_000);
    w.click(&Target::Step(Field::Bitrate, -1));
    w.click(&Target::Step(Field::Bitrate, -1));
    assert_eq!(w.st.config.bitrate_kbps, 39_000);
}

#[test]
fn changes_that_would_clear_the_replay_wait_for_the_user() {
    let mut w = on_page(Section::Video);
    w.click(&act(UiAction::SetFps(144)));
    assert_eq!(w.st.config.fps, 60);
    assert!(w.find(&act(UiAction::ApplyPending)).is_some());
    w.click(&act(UiAction::DiscardPending));
    assert!(!w.st.has_pending());
    assert!(w.find(&act(UiAction::ApplyPending)).is_none());

    w.click(&act(UiAction::SetFps(144)));
    w.click(&act(UiAction::SaveThenApply));
    assert_eq!(w.st.config.fps, 144);
}

#[test]
fn changes_made_while_recording_can_only_be_discarded() {
    let mut w = on_page(Section::Video);
    w.st.mode = RecorderMode::Recording;
    w.draw();
    w.click(&act(UiAction::SetFps(30)));
    assert_eq!(w.st.config.fps, 60);
    assert!(w.find(&act(UiAction::ApplyPending)).is_none());
    assert!(w.find(&act(UiAction::DiscardPending)).is_some());
}

#[test]
fn dragging_the_replay_bar_saves_less() {
    let mut w = Window::new();
    let bar = w.ui.replay_bar.unwrap();
    w.send(InputEvent::PointerDown(bar.x + bar.w * 0.2, bar.center_y()));
    assert!(w.ui.is_dragging());
    w.send(InputEvent::PointerMove(bar.x + bar.w * 0.6, 5.0));
    assert_eq!(w.ui.cursor(), Cursor::ResizeHorizontal);
    w.send(InputEvent::PointerUp);
    let save = act(UiAction::SaveReplay(None));
    assert_eq!(w.click(&save), [UiAction::SaveReplay(Some(12))]);
    assert_eq!(w.click(&save), [UiAction::SaveReplay(None)]);

    w.send(InputEvent::PointerDown(bar.x + bar.w * 0.6, bar.center_y()));
    w.send(InputEvent::PointerUp);
    w.st.mode = RecorderMode::Idle;
    w.draw();
    assert_eq!(w.ui.selection, None);
}

#[test]
fn a_clip_can_be_renamed_in_place() {
    let mut w = Window::new();
    let path = w.st.library.clips[1].path.clone();
    w.click(&Target::StartRename(path.clone()));
    w.type_text("Triple kill");
    assert_eq!(
        w.key(Key::Enter),
        [UiAction::RenameClip(path.clone(), "Triple kill".into())]
    );
    w.click(&Target::StartRename(path));
    assert!(w.key(Key::Enter).is_empty());
}

#[test]
fn volume_drags_snap_to_the_original_loudness() {
    let mut w = on_page(Section::Audio);
    let track = w.ui.volume_tracks[AudioSource::Mic as usize].unwrap();
    let y = track.center_y();
    w.send(InputEvent::PointerDown(track.x + track.w * 0.51, y));
    assert_eq!(w.st.config.mic_volume_pct, 100);
    w.send(InputEvent::PointerMove(track.right() + 40.0, y));
    assert_eq!(w.st.config.mic_volume_pct, 200);
    w.send(InputEvent::PointerUp);
}

#[test]
fn esc_steps_back_and_never_quits_while_capturing() {
    let mut w = on_page(Section::Audio);
    assert!(w.key(Key::Escape).is_empty());
    assert_eq!(w.ui.tab, Tab::Clips);
    assert!(w.key(Key::Escape).is_empty());
    w.st.mode = RecorderMode::Idle;
    assert_eq!(w.key(Key::Escape), [UiAction::Quit]);
}

#[test]
fn letter_keys_do_nothing_else_while_typing() {
    let mut w = Window::new();
    assert_eq!(w.key(Key::Letter('r')), [UiAction::ToggleRecord]);
    let path = w.st.library.clips[0].path.clone();
    w.click(&Target::StartRename(path));
    assert!(w.key(Key::Letter('r')).is_empty());
    assert!(w.key(Key::Space).is_empty());
}

#[test]
fn tab_reaches_every_control_and_scrolls_to_it() {
    let mut w = Window::with(demo_state(ThemeMode::Dark), (MIN_WIDTH, MIN_HEIGHT));
    let last = w.st.library.clips[3].path.clone();
    let wanted = act(UiAction::DeleteClip(last));
    let stops = w.ui.zones.iter().filter(|z| z.focusable).count();
    for _ in 0..stops {
        w.key(Key::Tab);
        if w.ui.focus.as_ref() == Some(&wanted) {
            break;
        }
    }
    assert_eq!(w.ui.focus.as_ref(), Some(&wanted));
    let zone = w.find(&wanted).unwrap();
    assert!((zone.rect.h - zone.full.h).abs() < 0.5, "{zone:?}");
    assert!(matches!(w.key(Key::Enter)[..], [UiAction::DeleteClip(_)]));
}

#[test]
fn menus_open_and_choose_with_the_keyboard() {
    let mut w = on_page(Section::Video);
    w.st.mode = RecorderMode::Idle;
    w.click(&Target::Menu(MenuKind::Display));
    w.key(Key::Down);
    w.key(Key::Down);
    assert_eq!(
        w.key(Key::Enter),
        [UiAction::SelectDisplay(Some("DISPLAY2".into()))]
    );
    assert_eq!(w.st.draft_screen().height, 1080);
}

#[test]
fn the_crash_notice_offers_a_report() {
    let mut w = Window::new();
    assert!(w.find(&act(UiAction::DismissNotice)).is_none());
    w.st.previous_run_crashed = true;
    w.draw();
    assert_eq!(
        w.click(&act(UiAction::SaveDebugReport)),
        [UiAction::SaveDebugReport]
    );
    assert!(w.find(&act(UiAction::DismissNotice)).is_none());
}

#[test]
fn question_mark_and_f1_open_the_shortcuts() {
    for event in [
        InputEvent::Text('?'),
        InputEvent::Key(Key::F1, Mods::default()),
    ] {
        let mut w = Window::new();
        w.send(event);
        assert_eq!(
            (w.ui.tab, w.ui.section),
            (Tab::Settings, Section::Shortcuts)
        );
    }
}
