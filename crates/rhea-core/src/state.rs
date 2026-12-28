//! Application state, recent clips, shortcuts, and UI actions.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::clock::friendly_time;
use crate::config::{
    AudioMixMode, CaptureSettings, GpuPreference, Resolution, RheaConfig, ThemePreference,
};
use crate::gpu::{DisplayInfo, GpuVendor, ProbeReport, SelectedEncoder, VideoCodec};
use crate::hotkey::{HotkeyBinding, HotkeyConfig, HotkeySlot};
use crate::settings::Screen;
use crate::theme::ThemeMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecorderMode {
    Idle,
    Armed,
    Recording,
    Flushing,
}

impl RecorderMode {
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Idle => "IDLE",
            Self::Armed => "REPLAY",
            Self::Recording => "REC",
            Self::Flushing => "SAVING",
        }
    }

    pub const fn is_active(self) -> bool {
        matches!(self, Self::Armed | Self::Recording | Self::Flushing)
    }
}

#[derive(Debug, Clone)]
pub struct LiveStats {
    pub fps: f32,
    pub dropped_frames: u64,
    pub buffer_used_bytes: usize,
    pub buffer_cap_bytes: usize,
    pub buffer_duration_secs: f32,
    pub recording_elapsed_secs: u64,
    pub recording_bytes: u64,
    /// Loudest recent sample of each source after its volume is applied, `0.0..=1.0`.
    pub desktop_level: f32,
    pub mic_level: f32,
    pub active_vendor: GpuVendor,
    pub active_encoder_label: String,
    pub zero_copy: bool,
    pub last_status_message: Option<String>,
}

impl Default for LiveStats {
    fn default() -> Self {
        Self {
            fps: 0.0,
            dropped_frames: 0,
            buffer_used_bytes: 0,
            buffer_cap_bytes: 45 * 1024 * 1024,
            buffer_duration_secs: 0.0,
            recording_elapsed_secs: 0,
            recording_bytes: 0,
            desktop_level: 0.0,
            mic_level: 0.0,
            active_vendor: GpuVendor::Other(0),
            active_encoder_label: "Probing GPUs...".into(),
            zero_copy: true,
            last_status_message: None,
        }
    }
}

/// Small RGB8 preview stored inside each saved clip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumbnail {
    pub rgb: Vec<u8>,
}

impl Thumbnail {
    pub const WIDTH: u32 = 192;
    pub const HEIGHT: u32 = 108;
    pub const BYTES: usize = (Self::WIDTH * Self::HEIGHT * 3) as usize;
}

#[derive(Debug, Clone, Default)]
pub struct RecentClip {
    pub file_name: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    /// `None` when the file does not say how long it is.
    pub duration_secs: Option<f32>,
    /// Modification time in seconds since the epoch, shifted to local time.
    pub modified_local_secs: i64,
    pub thumbnail: Option<Arc<Thumbnail>>,
}

impl RecentClip {
    pub fn stem(&self) -> &str {
        Path::new(&self.file_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&self.file_name)
    }

    /// The name the user gave the clip, or `None` while it still has Rhea's own file name.
    pub fn custom_name(&self) -> Option<&str> {
        let stem = self.stem();
        let automatic = stem.strip_prefix("Rhea_").is_some_and(|rest| {
            let stamp = rest.strip_prefix("Rec_").unwrap_or(rest);
            let digits = stamp.chars().filter(char::is_ascii_digit).count();
            digits >= 14
                && stamp
                    .chars()
                    .all(|c| c.is_ascii_digit() || "-_".contains(c))
        });
        (!automatic).then_some(stem)
    }

    pub fn is_recording(&self) -> bool {
        self.custom_name().is_none() && self.file_name.starts_with("Rhea_Rec_")
    }

    pub fn title(&self, now_local_secs: i64) -> String {
        self.custom_name().map_or_else(
            || friendly_time(self.modified_local_secs, now_local_secs),
            str::to_string,
        )
    }
}

/// The clips folder: the newest clips plus totals for everything in it.
#[derive(Debug, Clone, Default)]
pub struct ClipLibrary {
    pub clips: Vec<RecentClip>,
    pub total_count: usize,
    pub total_bytes: u64,
}

/// A deleted clip that is still on disk until the undo window closes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDelete {
    pub path: PathBuf,
    pub title: String,
}

#[derive(Debug, Clone, Copy)]
pub struct WindowKey {
    pub key: &'static str,
    pub description: &'static str,
}

/// Keys that work while Rhea's window is focused.
pub const WINDOW_KEYS: &[WindowKey] = &[
    WindowKey {
        key: "S",
        description: "Save the replay",
    },
    WindowKey {
        key: "R",
        description: "Start or stop recording",
    },
    WindowKey {
        key: "Space",
        description: "Turn replay on or off",
    },
    WindowKey {
        key: "M",
        description: "Mute or unmute the mic",
    },
    WindowKey {
        key: "O",
        description: "Open the clips folder",
    },
    WindowKey {
        key: "F1",
        description: "Show these shortcuts",
    },
    WindowKey {
        key: "Esc",
        description: "Go back, or close Rhea",
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    ToggleArm,
    /// Saves the last `n` seconds, or everything the replay is set to keep.
    SaveReplay(Option<u32>),
    ToggleRecord,
    SetCodec(VideoCodec),
    SetResolution(Resolution),
    SetFps(u32),
    SetBitrateKbps(u32),
    SelectGpu(GpuPreference),
    SelectDisplay(Option<String>),
    SetAudioMixMode(AudioMixMode),
    ApplyPending,
    SaveThenApply,
    DiscardPending,
    SetReplaySeconds(u32),
    ToggleDesktopAudio,
    ToggleMicAudio,
    SelectDesktopAudioDevice(Option<String>),
    SelectMicDevice(Option<String>),
    SetDesktopVolumePct(u8),
    SetMicVolumePct(u8),
    ToggleStartArmed,
    ToggleSaveChime,
    ChooseOutputDir,
    SetOutputDir(PathBuf),
    OpenClipsFolder,
    OpenClip(PathBuf),
    RevealClip(PathBuf),
    CopyClip(PathBuf),
    RenameClip(PathBuf, String),
    DeleteClip(PathBuf),
    UndoDelete,
    StartHotkeyCapture(HotkeySlot),
    CancelHotkeyCapture,
    SetHotkey(HotkeySlot, Option<HotkeyBinding>),
    ResetHotkeys,
    SetTheme(ThemePreference),
    ToggleDebugMode,
    SaveDebugReport,
    DismissNotice,
    Quit,
}

/// What happens when a capture setting changes right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyGate {
    Now,
    /// Applying would throw away replay footage, so the user decides.
    AskFirst,
    AfterRecording,
}

#[derive(Debug, Clone)]
pub struct AppState {
    pub theme: ThemeMode,
    pub mode: RecorderMode,
    /// Whether replay is running, including underneath a recording.
    pub replay_on: bool,
    pub config: RheaConfig,
    /// What the settings screen shows; differs from `config` while a change waits to be applied.
    pub draft: CaptureSettings,
    pub probe: ProbeReport,
    pub selected_encoder: Option<SelectedEncoder>,
    pub stats: LiveStats,
    pub library: Arc<ClipLibrary>,
    pub now_local_secs: i64,
    pub just_saved: Option<PathBuf>,
    /// Briefly true after a save, for screens that do not show the clip list.
    pub saved_flash: bool,
    pub just_copied: Option<PathBuf>,
    pub pending_delete: Option<PendingDelete>,
    pub recording_hotkey: Option<HotkeySlot>,
    pub hotkey_error: Option<String>,
    pub diagnostic_error: Option<String>,
    pub previous_run_crashed: bool,
}

impl AppState {
    pub fn new(theme: ThemeMode, config: RheaConfig, probe: ProbeReport) -> Self {
        let mut state = Self {
            theme,
            mode: RecorderMode::Idle,
            replay_on: false,
            stats: LiveStats {
                buffer_cap_bytes: config.ring_budget_bytes(),
                ..LiveStats::default()
            },
            draft: config.capture(),
            config,
            probe,
            selected_encoder: None,
            library: Arc::default(),
            now_local_secs: 0,
            just_saved: None,
            saved_flash: false,
            just_copied: None,
            pending_delete: None,
            recording_hotkey: None,
            hotkey_error: None,
            diagnostic_error: None,
            previous_run_crashed: false,
        };
        state.refresh_selected_encoder();
        state
    }

    pub fn refresh_selected_encoder(&mut self) {
        self.selected_encoder = self.probe.select_encoder(
            self.config.codec,
            self.config.gpu_preference.as_opt(),
            self.config.display_id.as_deref(),
        );
        self.stats.buffer_cap_bytes = self.config.ring_budget_bytes();
        if let Some(sel) = &self.selected_encoder {
            self.stats.active_vendor = sel.encoder.vendor;
            self.stats.active_encoder_label =
                format!("{} · {}", sel.encoder.name, sel.encoder.codec.label());
            self.stats.zero_copy = sel.zero_copy;
            self.diagnostic_error = None;
        } else {
            self.stats.active_vendor = GpuVendor::Other(0);
            self.stats.active_encoder_label = "No HW encoder detected".into();
            self.stats.zero_copy = false;
            self.diagnostic_error = Some(
                "No hardware video encoder found (NVIDIA NVENC, AMD VCN or Intel Quick Sync). Check your graphics driver."
                    .into(),
            );
        }
    }

    pub fn apply_gate(&self) -> ApplyGate {
        match self.mode {
            RecorderMode::Recording | RecorderMode::Flushing => ApplyGate::AfterRecording,
            RecorderMode::Armed if self.stats.buffer_duration_secs >= 1.0 => ApplyGate::AskFirst,
            RecorderMode::Armed | RecorderMode::Idle => ApplyGate::Now,
        }
    }

    pub fn has_pending(&self) -> bool {
        self.draft != self.config.capture()
    }

    /// Plain names of the settings waiting to be applied.
    pub fn pending_names(&self) -> Vec<&'static str> {
        let live = self.config.capture();
        let mut out = Vec::new();
        for (changed, name) in [
            (live.codec != self.draft.codec, "codec"),
            (live.resolution != self.draft.resolution, "resolution"),
            (live.fps != self.draft.fps, "frame rate"),
            (live.bitrate_kbps != self.draft.bitrate_kbps, "bitrate"),
            (
                live.gpu_preference != self.draft.gpu_preference,
                "graphics card",
            ),
            (live.display_id != self.draft.display_id, "display"),
            (
                live.audio_mix_mode != self.draft.audio_mix_mode,
                "audio tracks",
            ),
        ] {
            if changed {
                out.push(name);
            }
        }
        out
    }

    pub fn commit_draft(&mut self) {
        self.config.set_capture(&self.draft);
        self.refresh_selected_encoder();
    }

    fn edit_draft(&mut self, edit: impl FnOnce(&mut CaptureSettings)) {
        edit(&mut self.draft);
        if self.apply_gate() == ApplyGate::Now {
            self.commit_draft();
        }
    }

    pub fn apply_action(&mut self, action: UiAction) {
        match action {
            UiAction::SetCodec(codec) => self.edit_draft(|d| d.codec = codec),
            UiAction::SetResolution(res) => self.edit_draft(|d| d.resolution = res),
            UiAction::SetFps(fps) => self.edit_draft(|d| d.fps = fps),
            UiAction::SetBitrateKbps(kbps) => self.edit_draft(|d| d.bitrate_kbps = kbps),
            UiAction::SelectGpu(gpu) => {
                let before = std::mem::replace(&mut self.draft.gpu_preference, gpu.clone());
                let codec = if self.codec_available(self.draft.codec) {
                    None
                } else {
                    VideoCodec::ALL
                        .into_iter()
                        .find(|c| self.codec_available(*c))
                };
                self.draft.gpu_preference = before;
                self.edit_draft(|d| {
                    d.gpu_preference = gpu;
                    d.codec = codec.unwrap_or(d.codec);
                });
            }
            UiAction::SelectDisplay(id) => self.edit_draft(|d| d.display_id = id),
            UiAction::SetAudioMixMode(mode) => self.edit_draft(|d| d.audio_mix_mode = mode),
            UiAction::ApplyPending | UiAction::SaveThenApply => {
                if self.apply_gate() != ApplyGate::AfterRecording {
                    self.commit_draft();
                }
            }
            UiAction::DiscardPending => self.draft = self.config.capture(),
            UiAction::SetReplaySeconds(secs) => {
                self.config.replay_seconds = secs;
                self.stats.buffer_cap_bytes = self.config.ring_budget_bytes();
            }
            UiAction::ToggleDesktopAudio => {
                self.config.desktop_audio_enabled = !self.config.desktop_audio_enabled;
            }
            UiAction::ToggleMicAudio => self.config.mic_enabled = !self.config.mic_enabled,
            UiAction::SelectDesktopAudioDevice(id) => self.config.desktop_audio_device_id = id,
            UiAction::SelectMicDevice(id) => self.config.mic_device_id = id,
            UiAction::SetDesktopVolumePct(pct) => {
                self.config.desktop_volume_pct = pct.min(RheaConfig::MAX_AUDIO_VOLUME_PCT);
            }
            UiAction::SetMicVolumePct(pct) => {
                self.config.mic_volume_pct = pct.min(RheaConfig::MAX_AUDIO_VOLUME_PCT);
            }
            UiAction::ToggleStartArmed => self.config.start_armed = !self.config.start_armed,
            UiAction::ToggleSaveChime => self.config.save_chime = !self.config.save_chime,
            UiAction::SetOutputDir(dir) => self.config.output_dir = dir,
            UiAction::StartHotkeyCapture(slot) => {
                self.hotkey_error = None;
                self.recording_hotkey = (self.recording_hotkey != Some(slot)).then_some(slot);
            }
            UiAction::CancelHotkeyCapture => {
                self.recording_hotkey = None;
                self.hotkey_error = None;
            }
            UiAction::SetHotkey(slot, binding) => {
                self.config.hotkeys.set(slot, binding);
                self.recording_hotkey = None;
                self.hotkey_error = None;
            }
            UiAction::ResetHotkeys => {
                self.config.hotkeys = HotkeyConfig::default();
                self.recording_hotkey = None;
                self.hotkey_error = None;
            }
            UiAction::SetTheme(theme) => self.config.theme = theme,
            UiAction::ToggleDebugMode => self.config.debug_mode = !self.config.debug_mode,
            UiAction::SaveDebugReport => self.previous_run_crashed = false,
            UiAction::DismissNotice => {
                if self.previous_run_crashed {
                    self.previous_run_crashed = false;
                } else if self.stats.last_status_message.is_some() {
                    self.stats.last_status_message = None;
                } else {
                    self.diagnostic_error = None;
                }
            }
            UiAction::ToggleArm
            | UiAction::SaveReplay(_)
            | UiAction::ToggleRecord
            | UiAction::ChooseOutputDir
            | UiAction::OpenClipsFolder
            | UiAction::OpenClip(_)
            | UiAction::RevealClip(_)
            | UiAction::CopyClip(_)
            | UiAction::RenameClip(..)
            | UiAction::DeleteClip(_)
            | UiAction::UndoDelete
            | UiAction::Quit => {}
        }
    }

    /// The display being recorded for `display_id`, falling back the way capture does.
    pub fn display(&self, display_id: Option<&str>) -> Option<&DisplayInfo> {
        display_id
            .and_then(|id| self.probe.displays.iter().find(|d| d.id == id))
            .or_else(|| self.probe.displays.iter().find(|d| d.primary))
            .or_else(|| self.probe.displays.first())
    }

    pub fn draft_screen(&self) -> Screen {
        Screen::of(self.display(self.draft.display_id.as_deref()))
    }

    pub fn live_screen(&self) -> Screen {
        Screen::of(self.display(self.config.display_id.as_deref()))
    }

    /// Whether the graphics card that would encode the draft settings supports `codec`.
    pub fn codec_available(&self, codec: VideoCodec) -> bool {
        let adapter = match &self.draft.gpu_preference {
            GpuPreference::Adapter(id) => Some(id.as_str()),
            GpuPreference::Auto => None,
        };
        self.probe
            .encoders
            .iter()
            .filter(|e| e.codec == codec)
            .any(|e| {
                adapter.is_none() || e.adapter_id.is_none() || e.adapter_id.as_deref() == adapter
            })
    }

    pub fn gpu_label(&self, gpu: &GpuPreference) -> String {
        match gpu {
            GpuPreference::Auto => {
                let adapter = self
                    .display(self.draft.display_id.as_deref())
                    .and_then(|d| d.adapter_id.as_deref())
                    .and_then(|id| self.probe.adapters.iter().find(|a| a.id == id));
                match adapter {
                    Some(a) => format!("Automatic ({})", a.name),
                    None => "Automatic".into(),
                }
            }
            GpuPreference::Adapter(id) => self
                .probe
                .adapters
                .iter()
                .find(|a| &a.id == id)
                .map_or_else(|| "Not connected".into(), |a| a.name.clone()),
        }
    }

    pub fn display_label(&self, display_id: Option<&str>) -> String {
        match display_id {
            Some(id) => match self.probe.displays.iter().find(|d| d.id == id) {
                Some(d) => d.name.clone(),
                None => "Not connected".into(),
            },
            None => match self.display(None) {
                Some(d) => format!("Main display ({})", d.name),
                None => "Main display".into(),
            },
        }
    }

    pub fn desktop_audio_device_label(&self) -> String {
        audio_device_label(
            self.config.desktop_audio_device_id.as_deref(),
            &self.probe.audio_outputs,
        )
    }

    pub fn mic_device_label(&self) -> String {
        audio_device_label(
            self.config.mic_device_id.as_deref(),
            &self.probe.audio_inputs,
        )
    }
}

fn audio_device_label(selected: Option<&str>, devices: &[crate::gpu::AudioDeviceInfo]) -> String {
    match selected {
        Some(id) => devices
            .iter()
            .find(|d| d.id == id)
            .map_or_else(|| "Not connected".into(), |d| d.name.clone()),
        None => match devices.iter().find(|d| d.is_default) {
            Some(d) => format!("System default ({})", d.name),
            None => "System default".into(),
        },
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= 100.0 * MB {
        format!("{:.0} MB", b / MB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// `0:26`, `2:14` or `1:02:14`.
pub fn format_duration(secs: f32) -> String {
    format_clock(secs.round().max(0.0) as u64, 1)
}

/// `02:14` or `1:02:14`.
pub fn format_clock_mmss(secs: u64) -> String {
    format_clock(secs, 2)
}

fn format_clock(secs: u64, minute_digits: usize) -> String {
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:0minute_digits$}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn armed_with(seconds: f32) -> AppState {
        let mut state = AppState::new(
            ThemeMode::Dark,
            RheaConfig::default(),
            ProbeReport::default(),
        );
        state.mode = RecorderMode::Armed;
        state.stats.buffer_duration_secs = seconds;
        state
    }

    #[test]
    fn capture_changes_apply_at_once_when_nothing_would_be_lost() {
        let mut state = armed_with(0.0);
        state.apply_action(UiAction::SetBitrateKbps(27_500));
        assert_eq!(state.config.bitrate_kbps, 27_500);
        assert!(!state.has_pending());
    }

    #[test]
    fn capture_changes_wait_while_replay_holds_footage() {
        let mut state = armed_with(26.0);
        state.apply_action(UiAction::SetBitrateKbps(27_500));
        state.apply_action(UiAction::SetFps(144));
        assert_eq!(state.config.bitrate_kbps, 12_000);
        assert_eq!(state.pending_names(), vec!["frame rate", "bitrate"]);
        state.apply_action(UiAction::DiscardPending);
        assert!(!state.has_pending());
        state.apply_action(UiAction::SetFps(144));
        state.apply_action(UiAction::ApplyPending);
        assert_eq!(state.config.fps, 144);
    }

    #[test]
    fn a_recording_is_never_interrupted_by_settings() {
        let mut state = armed_with(0.0);
        state.mode = RecorderMode::Recording;
        state.apply_action(UiAction::SetCodec(VideoCodec::Hevc));
        state.apply_action(UiAction::ApplyPending);
        assert_eq!(state.config.codec, VideoCodec::H264);
        assert!(state.has_pending());
    }

    #[test]
    fn muting_and_length_never_wait() {
        let mut state = armed_with(26.0);
        state.apply_action(UiAction::ToggleMicAudio);
        state.apply_action(UiAction::SetReplaySeconds(90));
        assert!(state.config.mic_enabled);
        assert_eq!(state.config.replay_seconds, 90);
        assert!(!state.has_pending());
    }

    #[test]
    fn clip_titles_use_the_name_or_the_time() {
        let now = 20_810 * 86_400 + 80_000;
        let clip = |file_name: &str| RecentClip {
            file_name: file_name.into(),
            modified_local_secs: now - 60,
            ..RecentClip::default()
        };
        let auto = clip("Rhea_2026-12-23_20-48-19.mp4");
        assert_eq!(auto.title(now), "Today, 22:12");
        assert!(!auto.is_recording());
        assert!(clip("Rhea_Rec_2026-12-23_20-48-19.mp4").is_recording());
        assert_eq!(clip("Ace on Ascent.mp4").title(now), "Ace on Ascent");
        assert_eq!(clip("Rhea_best.mp4").custom_name(), Some("Rhea_best"));
    }

    #[test]
    fn sizes_and_durations_are_short() {
        assert_eq!(format_bytes(42_800_000), "40.8 MB");
        assert_eq!(format_bytes(448_000_000), "427 MB");
        assert_eq!(format_bytes(15_800_000_000), "14.7 GB");
        assert_eq!(format_duration(29.6), "0:30");
        assert_eq!(format_clock_mmss(134), "02:14");
        assert_eq!(format_clock_mmss(3_734), "1:02:14");
    }
}
