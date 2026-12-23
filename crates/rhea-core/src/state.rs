//! Application state, recent clips, shortcuts, and UI actions.

use std::path::PathBuf;

use crate::config::{AudioMixMode, GpuPreference, ResolutionPreset, RheaConfig};
use crate::gpu::{GpuVendor, ProbeReport, SelectedEncoder, VideoCodec};
use crate::hotkey::{HotkeyBinding, HotkeyConfig, HotkeySlot};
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
            active_vendor: GpuVendor::Other(0),
            active_encoder_label: "Probing GPUs...".into(),
            zero_copy: true,
            last_status_message: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RecentClip {
    pub file_name: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub duration_secs: f32,
    pub timestamp_label: String,
}

#[derive(Debug, Clone, Copy)]
pub struct ShortcutEntry {
    pub key: &'static str,
    pub global: &'static str,
    pub description: &'static str,
}

pub const SHORTCUTS: &[ShortcutEntry] = &[
    ShortcutEntry {
        key: "Space",
        global: "Alt+F8",
        description: "Start or stop instant replay buffer",
    },
    ShortcutEntry {
        key: "S",
        global: "Alt+F10",
        description: "Save replay buffer to faststart .mp4",
    },
    ShortcutEntry {
        key: "R",
        global: "Alt+F9",
        description: "Start or stop manual recording",
    },
    ShortcutEntry {
        key: "M",
        global: "Alt+M",
        description: "Toggle microphone mute",
    },
    ShortcutEntry {
        key: "O",
        global: "—",
        description: "Open saved clips folder",
    },
    ShortcutEntry {
        key: "?",
        global: "—",
        description: "Toggle keyboard shortcuts overlay",
    },
    ShortcutEntry {
        key: "Esc",
        global: "—",
        description: "Close overlay or hide window",
    },
    ShortcutEntry {
        key: "Ctrl+Q",
        global: "rhea quit",
        description: "Stop capture and exit cleanly (0 processes)",
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    ToggleArm,
    SaveReplay,
    ToggleRecord,
    CycleGpu,
    SetCodec(VideoCodec),
    SetResolution(ResolutionPreset),
    SetFps(u32),
    SetBitrateKbps(u32),
    SetReplaySeconds(u32),
    ToggleDesktopAudio,
    ToggleMicAudio,
    ToggleAudioMixMode,
    CycleDesktopAudioDevice,
    CycleMicDevice,
    SetDesktopVolumePct(u8),
    SetMicVolumePct(u8),
    OpenClipsFolder,
    OpenClip(usize),
    DeleteClip(usize),
    ToggleShortcuts,
    StartHotkeyCapture(HotkeySlot),
    CancelHotkeyCapture,
    SetHotkey(HotkeySlot, Option<HotkeyBinding>),
    ResetHotkeys,
    ToggleDebugMode,
    SaveDebugReport,
    ToggleTheme,
    Quit,
}

#[derive(Debug, Clone)]
pub struct AppState {
    pub theme: ThemeMode,
    pub mode: RecorderMode,
    pub config: RheaConfig,
    pub probe: ProbeReport,
    pub selected_encoder: Option<SelectedEncoder>,
    pub stats: LiveStats,
    pub recent_clips: Vec<RecentClip>,
    pub show_shortcuts: bool,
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
            stats: LiveStats {
                buffer_cap_bytes: config.ring_budget_bytes(),
                ..LiveStats::default()
            },
            config,
            probe,
            selected_encoder: None,
            recent_clips: Vec::new(),
            show_shortcuts: false,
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
                "No hardware video encoder found (NVIDIA NVENC / AMD VCN / Intel Arc QSV). Check GPU driver."
                    .into(),
            );
        }
    }

    pub fn apply_action(&mut self, action: UiAction) {
        match action {
            UiAction::ToggleArm => {
                self.mode = match self.mode {
                    RecorderMode::Idle => RecorderMode::Armed,
                    RecorderMode::Armed => RecorderMode::Idle,
                    other => other,
                };
            }
            UiAction::SaveReplay => {
                if self.mode == RecorderMode::Armed {
                    self.stats.last_status_message = Some("Flushing replay...".into());
                }
            }
            UiAction::ToggleRecord => {
                self.mode = match self.mode {
                    RecorderMode::Recording => RecorderMode::Idle,
                    _ => RecorderMode::Recording,
                };
            }
            UiAction::CycleGpu => {
                let adapters = &self.probe.adapters;
                if adapters.is_empty() {
                    self.config.gpu_preference = GpuPreference::Auto;
                } else {
                    self.config.gpu_preference = match &self.config.gpu_preference {
                        GpuPreference::Auto => GpuPreference::Adapter(adapters[0].id.clone()),
                        GpuPreference::Adapter(cur) => {
                            let idx = adapters.iter().position(|a| &a.id == cur);
                            match idx {
                                Some(i) if i + 1 < adapters.len() => {
                                    GpuPreference::Adapter(adapters[i + 1].id.clone())
                                }
                                _ => GpuPreference::Auto,
                            }
                        }
                    };
                }
                self.refresh_selected_encoder();
            }
            UiAction::SetCodec(codec) => {
                self.config.codec = codec;
                self.refresh_selected_encoder();
            }
            UiAction::SetResolution(res) => {
                self.config.resolution = res;
            }
            UiAction::SetFps(fps) => {
                self.config.fps = fps;
            }
            UiAction::SetBitrateKbps(kbps) => {
                self.config.bitrate_kbps = kbps;
                self.stats.buffer_cap_bytes = self.config.ring_budget_bytes();
            }
            UiAction::SetReplaySeconds(secs) => {
                self.config.replay_seconds = secs;
                self.stats.buffer_cap_bytes = self.config.ring_budget_bytes();
            }
            UiAction::ToggleDesktopAudio => {
                self.config.desktop_audio_enabled = !self.config.desktop_audio_enabled;
                self.stats.buffer_cap_bytes = self.config.ring_budget_bytes();
            }
            UiAction::ToggleMicAudio => {
                self.config.mic_enabled = !self.config.mic_enabled;
                self.stats.buffer_cap_bytes = self.config.ring_budget_bytes();
            }
            UiAction::ToggleAudioMixMode => {
                self.config.audio_mix_mode = match self.config.audio_mix_mode {
                    AudioMixMode::SingleMixed => AudioMixMode::DualTrack,
                    AudioMixMode::DualTrack => AudioMixMode::SingleMixed,
                };
                self.stats.buffer_cap_bytes = self.config.ring_budget_bytes();
            }
            UiAction::CycleDesktopAudioDevice => {
                let devices = &self.probe.audio_outputs;
                self.config.desktop_audio_device_id =
                    cycle_optional_device_id(&self.config.desktop_audio_device_id, devices);
            }
            UiAction::CycleMicDevice => {
                let devices = &self.probe.audio_inputs;
                self.config.mic_device_id =
                    cycle_optional_device_id(&self.config.mic_device_id, devices);
            }
            UiAction::SetDesktopVolumePct(pct) => {
                self.config.desktop_volume_pct = pct.min(RheaConfig::MAX_AUDIO_VOLUME_PCT);
            }
            UiAction::SetMicVolumePct(pct) => {
                self.config.mic_volume_pct = pct.min(RheaConfig::MAX_AUDIO_VOLUME_PCT);
            }
            UiAction::ToggleShortcuts => {
                self.show_shortcuts = !self.show_shortcuts;
                if !self.show_shortcuts {
                    self.recording_hotkey = None;
                    self.hotkey_error = None;
                }
            }
            UiAction::StartHotkeyCapture(slot) => {
                self.hotkey_error = None;
                if self.recording_hotkey == Some(slot) {
                    self.recording_hotkey = None;
                } else {
                    self.recording_hotkey = Some(slot);
                }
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
            UiAction::ToggleTheme => {
                self.theme = match self.theme {
                    ThemeMode::Dark => ThemeMode::Light,
                    ThemeMode::Light => ThemeMode::Dark,
                };
            }
            UiAction::ToggleDebugMode => {
                self.config.debug_mode = !self.config.debug_mode;
            }
            UiAction::SaveDebugReport => {
                self.previous_run_crashed = false;
            }
            UiAction::OpenClipsFolder
            | UiAction::OpenClip(_)
            | UiAction::DeleteClip(_)
            | UiAction::Quit => {}
        }
    }

    pub fn gpu_selection_label(&self) -> String {
        match &self.config.gpu_preference {
            GpuPreference::Auto => {
                if let Some(sel) = &self.selected_encoder
                    && let Some(adapter) = &sel.adapter
                {
                    format!("Auto · {}", adapter.name)
                } else {
                    "Auto · Display GPU".into()
                }
            }
            GpuPreference::Adapter(id) => self
                .probe
                .adapters
                .iter()
                .find(|a| &a.id == id)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| id.clone()),
        }
    }

    pub fn desktop_audio_device_label(&self) -> String {
        audio_device_selection_label(
            self.config.desktop_audio_device_id.as_deref(),
            &self.probe.audio_outputs,
            "System Output",
        )
    }

    pub fn mic_device_label(&self) -> String {
        audio_device_selection_label(
            self.config.mic_device_id.as_deref(),
            &self.probe.audio_inputs,
            "System Microphone",
        )
    }
}

fn cycle_optional_device_id(
    current: &Option<String>,
    devices: &[crate::gpu::AudioDeviceInfo],
) -> Option<String> {
    if devices.is_empty() {
        return None;
    }
    match current {
        None => Some(devices[0].id.clone()),
        Some(cur) => {
            let idx = devices.iter().position(|d| &d.id == cur);
            match idx {
                Some(i) if i + 1 < devices.len() => Some(devices[i + 1].id.clone()),
                _ => None,
            }
        }
    }
}

fn audio_device_selection_label(
    selected_id: Option<&str>,
    devices: &[crate::gpu::AudioDeviceInfo],
    fallback_default: &str,
) -> String {
    match selected_id {
        None => {
            if let Some(def) = devices
                .iter()
                .find(|d| d.is_default)
                .or_else(|| devices.first())
            {
                format!("Default · {}", def.name)
            } else {
                format!("Default · {fallback_default}")
            }
        }
        Some(id) => devices
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| format!("Default · {fallback_default}")),
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_duration_sec(secs: f32) -> String {
    let total = secs.round().max(0.0) as u64;
    let m = total / 60;
    let s = total % 60;
    if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

pub fn format_clock_mmss(secs: u64) -> String {
    let m = secs / 60;
    let s = secs % 60;
    format!("{m:02}:{s:02}")
}
