//! Zero-dependency core domain logic for Rhea Reel.

pub mod clock;
pub mod config;
pub mod diag;
pub mod gpu;
pub mod health;
pub mod hotkey;
pub mod ring;
pub mod state;
pub mod theme;

pub use config::{AudioMixMode, GpuPreference, RateControl, ResolutionPreset, RheaConfig};
pub use gpu::{
    AudioDeviceInfo, AudioDeviceKind, DisplayInfo, EncodeBackend, GpuAdapter, GpuVendor,
    HardwareEncoderInfo, ProbeReport, SelectedEncoder, VideoCodec,
};
pub use hotkey::{HotkeyBinding, HotkeyConfig, HotkeyKey, HotkeyModifiers, HotkeySlot};
pub use ring::{EncodedPacket, GopRingBuffer, RingSnapshot, TrackKind};
pub use state::{
    AppState, LiveStats, RecentClip, RecorderMode, SHORTCUTS, ShortcutEntry, UiAction,
    format_bytes, format_clock_mmss, format_duration_sec,
};
pub use theme::{
    Color, Palette, RADIUS_FIELD, RADIUS_PAD, RADIUS_PANEL, RADIUS_SEGMENT, SHADOW_BLUR,
    SHADOW_OFFSET_Y, ThemeMode,
};
