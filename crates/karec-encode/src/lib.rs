//! Cross-GPU hardware probe & capture/encode engine for NVIDIA, AMD, and Intel Arc.

pub mod audio_gain;
pub mod engine;
pub mod h264_ipcm;

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(windows)]
pub mod win_audio;
#[cfg(windows)]
pub mod windows_impl;

pub use engine::{CaptureEngine, scan_recent_clips};
use karec_core::ProbeReport;

/// Probes all connected GPUs and hardware video encoders across NVIDIA, AMD, and Intel Arc.
pub fn probe_hardware() -> ProbeReport {
    #[cfg(windows)]
    {
        windows_impl::probe_windows()
    }
    #[cfg(target_os = "linux")]
    {
        linux::probe_linux()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        ProbeReport {
            platform: std::env::consts::OS.into(),
            notes: vec!["Unsupported OS".into()],
            ..ProbeReport::default()
        }
    }
}
