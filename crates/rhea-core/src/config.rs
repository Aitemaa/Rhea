//! Zero-dependency configuration schema and parser for Rhea Reel.

use std::path::PathBuf;

use crate::gpu::VideoCodec;
use crate::hotkey::{HotkeyBinding, HotkeyConfig, HotkeySlot};
use crate::settings::{
    MAX_BITRATE_KBPS, MAX_FPS, MAX_REPLAY_SECONDS, MIN_BITRATE_KBPS, MIN_FPS, MIN_HEIGHT,
    MIN_REPLAY_SECONDS,
};
use crate::theme::ThemeMode;

/// Output size, given as a height; the width follows the display's aspect ratio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Native,
    Height(u32),
}

impl Resolution {
    pub fn id(self) -> String {
        match self {
            Self::Native => "native".into(),
            Self::Height(h) => format!("{h}p"),
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        if s == "native" {
            return Some(Self::Native);
        }
        let height: u32 = s.strip_suffix('p').unwrap_or(&s).parse().ok()?;
        Some(Self::Height(height.clamp(MIN_HEIGHT, 8_640) & !1))
    }

    /// Computes even target dimensions preserving source aspect ratio.
    pub fn resolve(self, src_w: u32, src_h: u32) -> (u32, u32) {
        let src_w = src_w.max(16);
        let src_h = src_h.max(16);
        let target_h = match self {
            Self::Height(h) => h.min(src_h),
            Self::Native => src_h,
        };
        let target_w = ((src_w as u64 * target_h as u64) / src_h as u64) as u32;
        // Hardware encoders require even dimensions (macroblock alignment).
        ((target_w & !1).max(16), (target_h & !1).max(16))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemePreference {
    System,
    Dark,
    Light,
}

impl ThemePreference {
    pub const ALL: [Self; 3] = [Self::System, Self::Dark, Self::Light];

    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        let s = s.trim();
        Self::ALL
            .into_iter()
            .find(|t| t.id().eq_ignore_ascii_case(s))
    }

    pub const fn resolve(self, os: ThemeMode) -> ThemeMode {
        match self {
            Self::System => os,
            Self::Dark => ThemeMode::Dark,
            Self::Light => ThemeMode::Light,
        }
    }
}

/// The settings that can only change by restarting capture, which empties the replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureSettings {
    pub codec: VideoCodec,
    pub resolution: Resolution,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub gpu_preference: GpuPreference,
    pub display_id: Option<String>,
    pub audio_mix_mode: AudioMixMode,
}

impl CaptureSettings {
    pub const fn audio_kbps(&self) -> u32 {
        match self.audio_mix_mode {
            AudioMixMode::SingleMixed => 192,
            AudioMixMode::DualTrack => 384,
        }
    }

    /// Approximate file size of `seconds` of video with these settings.
    pub fn estimated_bytes(&self, seconds: u32) -> u64 {
        u64::from(self.bitrate_kbps + self.audio_kbps()) * 1000 / 8 * u64::from(seconds)
    }

    /// Memory needed to hold `seconds` of replay, with room for the newest GOP to complete.
    pub fn replay_memory_bytes(&self, seconds: u32) -> u64 {
        (self.estimated_bytes(seconds) * 115 / 100).max(4 * 1024 * 1024)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateControl {
    Cbr,
    Vbr,
}

impl RateControl {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Cbr => "cbr",
            Self::Vbr => "vbr",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cbr" => Some(Self::Cbr),
            "vbr" => Some(Self::Vbr),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioMixMode {
    SingleMixed,
    DualTrack,
}

impl AudioMixMode {
    pub const fn id(self) -> &'static str {
        match self {
            Self::SingleMixed => "single",
            Self::DualTrack => "dual",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "single" => Some(Self::SingleMixed),
            "dual" => Some(Self::DualTrack),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuPreference {
    Auto,
    Adapter(String),
}

impl GpuPreference {
    pub fn as_opt(&self) -> Option<&str> {
        match self {
            Self::Auto => None,
            Self::Adapter(s) => Some(s.as_str()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RheaConfig {
    pub replay_seconds: u32,
    pub resolution: Resolution,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub codec: VideoCodec,
    pub rate_control: RateControl,
    pub gpu_preference: GpuPreference,
    pub display_id: Option<String>,
    pub desktop_audio_enabled: bool,
    pub desktop_audio_device_id: Option<String>,
    pub desktop_volume_pct: u8,
    pub mic_enabled: bool,
    pub mic_device_id: Option<String>,
    pub mic_volume_pct: u8,
    pub audio_mix_mode: AudioMixMode,
    pub save_chime: bool,
    pub start_armed: bool,
    pub theme: ThemePreference,
    pub debug_mode: bool,
    pub hotkeys: HotkeyConfig,
    pub output_dir: PathBuf,
}

impl Default for RheaConfig {
    fn default() -> Self {
        Self {
            replay_seconds: 30,
            resolution: Resolution::Height(1080),
            fps: 60,
            bitrate_kbps: 12_000,
            codec: VideoCodec::H264,
            rate_control: RateControl::Cbr,
            gpu_preference: GpuPreference::Auto,
            display_id: None,
            desktop_audio_enabled: true,
            desktop_audio_device_id: None,
            desktop_volume_pct: 100,
            mic_enabled: false,
            mic_device_id: None,
            mic_volume_pct: 85,
            audio_mix_mode: AudioMixMode::SingleMixed,
            save_chime: true,
            start_armed: false,
            theme: ThemePreference::System,
            debug_mode: false,
            hotkeys: HotkeyConfig::default(),
            output_dir: default_output_dir(),
        }
    }
}

impl RheaConfig {
    /// Maximum software recording gain percentage (100% = unity, 200% = +6 dB boost).
    pub const MAX_AUDIO_VOLUME_PCT: u8 = 200;

    pub fn capture(&self) -> CaptureSettings {
        CaptureSettings {
            codec: self.codec,
            resolution: self.resolution,
            fps: self.fps,
            bitrate_kbps: self.bitrate_kbps,
            gpu_preference: self.gpu_preference.clone(),
            display_id: self.display_id.clone(),
            audio_mix_mode: self.audio_mix_mode,
        }
    }

    pub fn set_capture(&mut self, capture: &CaptureSettings) {
        self.codec = capture.codec;
        self.resolution = capture.resolution;
        self.fps = capture.fps;
        self.bitrate_kbps = capture.bitrate_kbps;
        self.gpu_preference = capture.gpu_preference.clone();
        self.display_id = capture.display_id.clone();
        self.audio_mix_mode = capture.audio_mix_mode;
    }

    /// Computes strict ring-buffer byte budget from bitrate + audio + 15% GOP headroom.
    pub fn ring_budget_bytes(&self) -> usize {
        self.capture().replay_memory_bytes(self.replay_seconds) as usize
    }

    pub fn to_toml(&self) -> String {
        let mut out = String::from("# Rhea Reel configuration\n");
        out.push_str(&format!("replay_seconds = {}\n", self.replay_seconds));
        out.push_str(&format!("resolution = \"{}\"\n", self.resolution.id()));
        out.push_str(&format!("fps = {}\n", self.fps));
        out.push_str(&format!("bitrate_kbps = {}\n", self.bitrate_kbps));
        out.push_str(&format!("codec = \"{}\"\n", self.codec.id()));
        out.push_str(&format!("rate_control = \"{}\"\n", self.rate_control.id()));
        match &self.gpu_preference {
            GpuPreference::Auto => out.push_str("gpu_preference = \"auto\"\n"),
            GpuPreference::Adapter(id) => {
                out.push_str(&format!("gpu_preference = \"{}\"\n", escape_str(id)));
            }
        }
        if let Some(d) = &self.display_id {
            out.push_str(&format!("display_id = \"{}\"\n", escape_str(d)));
        }
        out.push_str(&format!(
            "desktop_audio_enabled = {}\n",
            self.desktop_audio_enabled
        ));
        if let Some(d) = &self.desktop_audio_device_id {
            out.push_str(&format!(
                "desktop_audio_device_id = \"{}\"\n",
                escape_str(d)
            ));
        }
        out.push_str(&format!(
            "desktop_volume_pct = {}\n",
            self.desktop_volume_pct
        ));
        out.push_str(&format!("mic_enabled = {}\n", self.mic_enabled));
        if let Some(m) = &self.mic_device_id {
            out.push_str(&format!("mic_device_id = \"{}\"\n", escape_str(m)));
        }
        out.push_str(&format!("mic_volume_pct = {}\n", self.mic_volume_pct));
        out.push_str(&format!(
            "audio_mix_mode = \"{}\"\n",
            self.audio_mix_mode.id()
        ));
        out.push_str(&format!("save_chime = {}\n", self.save_chime));
        out.push_str(&format!("start_armed = {}\n", self.start_armed));
        out.push_str(&format!("theme = \"{}\"\n", self.theme.id()));
        out.push_str(&format!("debug_mode = {}\n", self.debug_mode));
        out.push_str(&format!(
            "hotkey_toggle_arm = \"{}\"\n",
            self.hotkeys.toml_value(HotkeySlot::ToggleArm)
        ));
        out.push_str(&format!(
            "hotkey_save_replay = \"{}\"\n",
            self.hotkeys.toml_value(HotkeySlot::SaveReplay)
        ));
        out.push_str(&format!(
            "hotkey_toggle_record = \"{}\"\n",
            self.hotkeys.toml_value(HotkeySlot::ToggleRecord)
        ));
        out.push_str(&format!(
            "hotkey_toggle_mic = \"{}\"\n",
            self.hotkeys.toml_value(HotkeySlot::ToggleMic)
        ));
        out.push_str(&format!(
            "output_dir = \"{}\"\n",
            escape_str(&self.output_dir.to_string_lossy())
        ));
        out
    }

    pub fn from_toml(text: &str) -> Self {
        let mut cfg = Self::default();
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "replay_seconds" => {
                    if let Ok(n) = val.parse::<u32>() {
                        cfg.replay_seconds = n.clamp(MIN_REPLAY_SECONDS, MAX_REPLAY_SECONDS);
                    }
                }
                "resolution" => {
                    if let Some(r) = Resolution::from_id(&unquote(val)) {
                        cfg.resolution = r;
                    }
                }
                "fps" => {
                    if let Ok(n) = val.parse::<u32>() {
                        cfg.fps = n.clamp(MIN_FPS, MAX_FPS);
                    }
                }
                "bitrate_kbps" => {
                    if let Ok(n) = val.parse::<u32>() {
                        cfg.bitrate_kbps = n.clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS);
                    }
                }
                "codec" => {
                    if let Some(c) = VideoCodec::from_id(&unquote(val)) {
                        cfg.codec = c;
                    }
                }
                "rate_control" => {
                    if let Some(rc) = RateControl::from_id(&unquote(val)) {
                        cfg.rate_control = rc;
                    }
                }
                "gpu_preference" => {
                    let s = unquote(val);
                    if s.is_empty() || s.eq_ignore_ascii_case("auto") {
                        cfg.gpu_preference = GpuPreference::Auto;
                    } else {
                        cfg.gpu_preference = GpuPreference::Adapter(s);
                    }
                }
                "display_id" => {
                    let s = unquote(val);
                    cfg.display_id = if s.is_empty() { None } else { Some(s) };
                }
                "desktop_audio_enabled" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.desktop_audio_enabled = b;
                    }
                }
                "desktop_audio_device_id" => {
                    let s = unquote(val);
                    cfg.desktop_audio_device_id = if s.is_empty() { None } else { Some(s) };
                }
                "desktop_volume_pct" => {
                    if let Ok(n) = val.parse::<u8>() {
                        cfg.desktop_volume_pct = n.min(Self::MAX_AUDIO_VOLUME_PCT);
                    }
                }
                "mic_enabled" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.mic_enabled = b;
                    }
                }
                "mic_device_id" => {
                    let s = unquote(val);
                    cfg.mic_device_id = if s.is_empty() { None } else { Some(s) };
                }
                "mic_volume_pct" => {
                    if let Ok(n) = val.parse::<u8>() {
                        cfg.mic_volume_pct = n.min(Self::MAX_AUDIO_VOLUME_PCT);
                    }
                }
                "audio_mix_mode" => {
                    if let Some(m) = AudioMixMode::from_id(&unquote(val)) {
                        cfg.audio_mix_mode = m;
                    }
                }
                "save_chime" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.save_chime = b;
                    }
                }
                "start_armed" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.start_armed = b;
                    }
                }
                "theme" => {
                    if let Some(t) = ThemePreference::from_id(&unquote(val)) {
                        cfg.theme = t;
                    }
                }
                "debug_mode" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.debug_mode = b;
                    }
                }
                "hotkey_toggle_arm" => {
                    let s = unquote(val);
                    if s.eq_ignore_ascii_case("none") || s.is_empty() {
                        cfg.hotkeys.set(HotkeySlot::ToggleArm, None);
                    } else if let Some(b) = HotkeyBinding::parse(&s) {
                        cfg.hotkeys.set(HotkeySlot::ToggleArm, Some(b));
                    }
                }
                "hotkey_save_replay" => {
                    let s = unquote(val);
                    if s.eq_ignore_ascii_case("none") || s.is_empty() {
                        cfg.hotkeys.set(HotkeySlot::SaveReplay, None);
                    } else if let Some(b) = HotkeyBinding::parse(&s) {
                        cfg.hotkeys.set(HotkeySlot::SaveReplay, Some(b));
                    }
                }
                "hotkey_toggle_record" => {
                    let s = unquote(val);
                    if s.eq_ignore_ascii_case("none") || s.is_empty() {
                        cfg.hotkeys.set(HotkeySlot::ToggleRecord, None);
                    } else if let Some(b) = HotkeyBinding::parse(&s) {
                        cfg.hotkeys.set(HotkeySlot::ToggleRecord, Some(b));
                    }
                }
                "hotkey_toggle_mic" => {
                    let s = unquote(val);
                    if s.eq_ignore_ascii_case("none") || s.is_empty() {
                        cfg.hotkeys.set(HotkeySlot::ToggleMic, None);
                    } else if let Some(b) = HotkeyBinding::parse(&s) {
                        cfg.hotkeys.set(HotkeySlot::ToggleMic, Some(b));
                    }
                }
                "output_dir" => {
                    let s = unquote(val);
                    if !s.is_empty() {
                        cfg.output_dir = PathBuf::from(s);
                    }
                }
                _ => {}
            }
        }
        cfg
    }
}

pub fn default_config_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let portable = dir.join("rhea.toml");
        if portable.exists() {
            return portable;
        }
    }
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("rhea").join("config.toml");
        }
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("rhea").join("config.toml");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".config")
            .join("rhea")
            .join("config.toml");
    }
    PathBuf::from("rhea.toml")
}

pub fn default_output_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            return PathBuf::from(profile).join("Videos").join("Rhea");
        }
    }
    if let Ok(xdg_vid) = std::env::var("XDG_VIDEOS_DIR")
        && !xdg_vid.is_empty()
    {
        return PathBuf::from(xdg_vid).join("Rhea");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join("Videos").join("Rhea");
    }
    PathBuf::from("clips")
}

fn escape_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn unquote(val: &str) -> String {
    let trimmed = val.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        inner.replace("\\\"", "\"").replace("\\\\", "\\")
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trip() {
        let cfg = RheaConfig {
            replay_seconds: 60,
            resolution: Resolution::Height(902),
            fps: 144,
            bitrate_kbps: 27_500,
            codec: VideoCodec::Hevc,
            rate_control: RateControl::Vbr,
            gpu_preference: GpuPreference::Adapter("intel-arc-0".into()),
            display_id: Some("DP-1".into()),
            desktop_audio_enabled: true,
            desktop_audio_device_id: Some("{0.0.0.00000000}.{speakers-1}".into()),
            desktop_volume_pct: 90,
            mic_enabled: true,
            mic_device_id: Some("{0.0.1.00000000}.{usb-mic-1}".into()),
            mic_volume_pct: 75,
            audio_mix_mode: AudioMixMode::DualTrack,
            save_chime: false,
            start_armed: true,
            theme: ThemePreference::Light,
            debug_mode: true,
            hotkeys: HotkeyConfig {
                toggle_arm: HotkeyBinding::parse("Ctrl+Shift+R"),
                save_replay: HotkeyBinding::parse("F10"),
                toggle_record: HotkeyBinding::parse("Alt+F7"),
                toggle_mic: None,
            },
            output_dir: PathBuf::from("/tmp/Rhea Clips"),
        };
        let toml = cfg.to_toml();
        let parsed = RheaConfig::from_toml(&toml);
        assert_eq!(parsed, cfg);
    }

    #[test]
    fn audio_volume_pct_supports_boost_and_clamps_to_max() {
        let parsed = RheaConfig::from_toml("desktop_volume_pct = 150\nmic_volume_pct = 250\n");
        assert_eq!(parsed.desktop_volume_pct, 150);
        assert_eq!(parsed.mic_volume_pct, RheaConfig::MAX_AUDIO_VOLUME_PCT);
    }

    #[test]
    fn older_config_files_still_load() {
        let old = RheaConfig::from_toml("resolution = \"1440p\"\nfps = 60\nbitrate_kbps = 35000\n");
        assert_eq!(old.resolution, Resolution::Height(1440));
        assert_eq!((old.fps, old.bitrate_kbps), (60, 35_000));
        assert_eq!(old.theme, ThemePreference::System);
        let odd = RheaConfig::from_toml("resolution = \"banana\"\nfps = 9999\n");
        assert_eq!(odd.resolution, Resolution::Height(1080));
        assert_eq!(odd.fps, MAX_FPS);
    }

    #[test]
    fn capture_settings_round_trip_through_config() {
        let mut cfg = RheaConfig::default();
        let mut capture = cfg.capture();
        capture.fps = 90;
        capture.display_id = Some("DP-2".into());
        cfg.set_capture(&capture);
        assert_eq!(cfg.capture(), capture);
        assert_eq!(cfg.fps, 90);
    }

    #[test]
    fn resolution_preserves_aspect_and_even_bounds() {
        assert_eq!(Resolution::Height(1080).resolve(2560, 1440), (1920, 1080));
        assert_eq!(Resolution::Height(1080).resolve(3440, 1440), (2580, 1080));
        assert_eq!(Resolution::Native.resolve(1921, 1081), (1920, 1080));
    }
}
