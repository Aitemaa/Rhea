//! Zero-dependency core domain logic for Rhea Reel.

pub mod clock;
pub mod config;
pub mod diag;
pub mod gpu;
pub mod health;
pub mod hotkey;
pub mod ring;
pub mod settings;
pub mod state;
pub mod theme;

pub use config::{
    AudioMixMode, CaptureSettings, GpuPreference, RateControl, Resolution, RheaConfig,
    ThemePreference,
};
pub use gpu::{
    AudioDeviceInfo, AudioDeviceKind, DisplayInfo, EncodeBackend, GpuAdapter, GpuVendor,
    HardwareEncoderInfo, ProbeReport, SelectedEncoder, VideoCodec,
};
pub use hotkey::{HotkeyBinding, HotkeyConfig, HotkeyKey, HotkeyModifiers, HotkeySlot};
pub use ring::{EncodedPacket, GopRingBuffer, RingSnapshot, TrackKind};
pub use settings::{Entry, Field, Screen};
pub use state::{
    AppState, ApplyGate, ClipLibrary, LiveStats, PendingDelete, RecentClip, RecorderMode,
    Thumbnail, UiAction, WINDOW_KEYS, WindowKey, format_bytes, format_clock_mmss, format_duration,
};
pub use theme::{
    Color, Palette, RADIUS_FIELD, RADIUS_PAD, RADIUS_PANEL, RADIUS_SEGMENT, SHADOW_BLUR,
    SHADOW_OFFSET_Y, ThemeMode,
};
