//! Live audio controls shared with the capture thread, and soft-knee PCM conversion.
//!
//! Volumes, mutes and device choices change purely inside Rhea's encoding pipeline, without
//! touching OS mixer settings and without restarting capture.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use rhea_core::RheaConfig;

const PEAK_FALLOFF: f32 = 0.8;

/// Whether a sound source is recorded, and from which device (`None` follows the system default).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceChoice {
    pub enabled: bool,
    pub device_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioSources {
    pub desktop: SourceChoice,
    pub mic: SourceChoice,
}

impl AudioSources {
    pub fn from_config(config: &RheaConfig) -> Self {
        Self {
            desktop: SourceChoice {
                enabled: config.desktop_audio_enabled,
                device_id: config.desktop_audio_device_id.clone(),
            },
            mic: SourceChoice {
                enabled: config.mic_enabled,
                device_id: config.mic_device_id.clone(),
            },
        }
    }
}

/// Everything about sound that can change while capture keeps running.
#[derive(Debug)]
pub struct AudioGainState {
    desktop_pct: AtomicU8,
    mic_pct: AtomicU8,
    desktop_peak: AtomicU32,
    mic_peak: AtomicU32,
    sources: Mutex<AudioSources>,
    generation: AtomicU32,
    warning: Mutex<Option<String>>,
}

impl AudioGainState {
    pub fn new(config: &RheaConfig) -> Self {
        let state = Self {
            desktop_pct: AtomicU8::new(0),
            mic_pct: AtomicU8::new(0),
            desktop_peak: AtomicU32::new(0),
            mic_peak: AtomicU32::new(0),
            sources: Mutex::new(AudioSources::from_config(config)),
            generation: AtomicU32::new(0),
            warning: Mutex::new(None),
        };
        state.set(config.desktop_volume_pct, config.mic_volume_pct);
        state
    }

    pub fn update(&self, config: &RheaConfig) {
        self.set(config.desktop_volume_pct, config.mic_volume_pct);
        let wanted = AudioSources::from_config(config);
        if let Ok(mut sources) = self.sources.lock()
            && *sources != wanted
        {
            *sources = wanted;
            self.generation.fetch_add(1, Ordering::Release);
        }
    }

    pub fn sources(&self) -> AudioSources {
        self.sources.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Changes whenever [`Self::sources`] does, so the audio thread can check cheaply.
    pub fn generation(&self) -> u32 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn set_warning(&self, text: String) {
        if let Ok(mut warning) = self.warning.lock() {
            *warning = Some(text);
        }
    }

    pub fn take_warning(&self) -> Option<String> {
        self.warning.lock().ok()?.take()
    }

    pub fn report_peaks(&self, desktop: f32, mic: f32) {
        for (slot, peak) in [(&self.desktop_peak, desktop), (&self.mic_peak, mic)] {
            let held = f32::from_bits(slot.load(Ordering::Relaxed)) * PEAK_FALLOFF;
            slot.store(peak.max(held).to_bits(), Ordering::Relaxed);
        }
    }

    pub fn clear_peaks(&self) {
        self.desktop_peak.store(0, Ordering::Relaxed);
        self.mic_peak.store(0, Ordering::Relaxed);
    }

    /// Desktop and microphone peaks, `0.0..=1.0`.
    pub fn peaks(&self) -> (f32, f32) {
        let read = |slot: &AtomicU32| {
            let peak = f32::from_bits(slot.load(Ordering::Relaxed));
            if peak < 0.001 { 0.0 } else { peak.min(1.0) }
        };
        (read(&self.desktop_peak), read(&self.mic_peak))
    }

    pub fn set(&self, desktop_pct: u8, mic_pct: u8) {
        self.desktop_pct.store(
            desktop_pct.min(RheaConfig::MAX_AUDIO_VOLUME_PCT),
            Ordering::Relaxed,
        );
        self.mic_pct.store(
            mic_pct.min(RheaConfig::MAX_AUDIO_VOLUME_PCT),
            Ordering::Relaxed,
        );
    }

    pub fn desktop_pct(&self) -> u8 {
        self.desktop_pct.load(Ordering::Relaxed)
    }

    pub fn mic_pct(&self) -> u8 {
        self.mic_pct.load(Ordering::Relaxed)
    }

    pub fn desktop_gain(&self) -> f32 {
        pct_to_gain(self.desktop_pct())
    }

    pub fn mic_gain(&self) -> f32 {
        pct_to_gain(self.mic_pct())
    }
}

/// Converts a volume percentage (`0..=200`) into a linear amplitude multiplier (`0.0..=2.0`).
#[inline]
pub fn pct_to_gain(pct: u8) -> f32 {
    pct.min(RheaConfig::MAX_AUDIO_VOLUME_PCT) as f32 / 100.0
}

/// Linearly interpolates gain across a frame to avoid zipper clicks when adjusting sliders live.
#[inline]
pub fn ramp_gain(start: f32, target: f32, sample_idx: usize, frame_len: usize) -> f32 {
    if (target - start).abs() < f32::EPSILON || frame_len == 0 {
        target
    } else {
        start + (target - start) * ((sample_idx + 1) as f32 / frame_len as f32)
    }
}

/// Converts a floating-point PCM sample into signed 16-bit PCM with a C1-continuous soft-knee
/// limiter above `0.92` so boosted or summed channels never suffer harsh digital clipping.
#[inline]
pub fn soft_limit_f32_to_i16(sample: f32) -> i16 {
    if !sample.is_finite() {
        return 0;
    }
    const KNEE: f32 = 0.92;
    const HEADROOM: f32 = 1.0 - KNEE;
    let abs = sample.abs();
    let limited = if abs <= KNEE {
        sample
    } else {
        let excess = (abs - KNEE) / HEADROOM;
        sample.signum() * (KNEE + HEADROOM * excess.tanh())
    };
    (limited.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_state_clamps_and_updates_live() {
        let gains = AudioGainState::new(&RheaConfig {
            desktop_volume_pct: 90,
            mic_volume_pct: 250,
            ..RheaConfig::default()
        });
        assert_eq!(gains.desktop_pct(), 90);
        assert_eq!(gains.mic_pct(), RheaConfig::MAX_AUDIO_VOLUME_PCT);
        assert!((gains.desktop_gain() - 0.9).abs() < 1e-6);
        assert!((gains.mic_gain() - 2.0).abs() < 1e-6);

        gains.set(0, 145);
        assert_eq!(gains.desktop_pct(), 0);
        assert_eq!(gains.mic_pct(), 145);
        assert!((gains.mic_gain() - 1.45).abs() < 1e-6);
    }

    #[test]
    fn only_source_changes_bump_the_generation() {
        let mut config = RheaConfig::default();
        let gains = AudioGainState::new(&config);
        let start = gains.generation();
        config.desktop_volume_pct = 40;
        gains.update(&config);
        assert_eq!(gains.generation(), start);
        config.mic_enabled = true;
        gains.update(&config);
        assert_ne!(gains.generation(), start);
        assert!(gains.sources().mic.enabled);
    }

    #[test]
    fn peaks_rise_at_once_and_fall_gradually() {
        let gains = AudioGainState::new(&RheaConfig::default());
        gains.report_peaks(0.9, 0.0);
        assert_eq!(gains.peaks(), (0.9, 0.0));
        gains.report_peaks(0.0, 1.7);
        let (desktop, mic) = gains.peaks();
        assert!(desktop > 0.5 && desktop < 0.9);
        assert_eq!(mic, 1.0);
        for _ in 0..60 {
            gains.report_peaks(0.0, 0.0);
        }
        assert_eq!(gains.peaks(), (0.0, 0.0));
    }

    #[test]
    fn ramp_gain_reaches_target_smoothly() {
        let g0 = ramp_gain(0.5, 1.5, 0, 1024);
        let g_mid = ramp_gain(0.5, 1.5, 511, 1024);
        let g_end = ramp_gain(0.5, 1.5, 1023, 1024);
        assert!(g0 > 0.5 && g0 < 0.51);
        assert!((g_mid - 1.0).abs() < 1e-5);
        assert!((g_end - 1.5).abs() < 1e-6);
    }

    #[test]
    fn soft_limiter_is_linear_below_knee_and_bounded_above() {
        assert_eq!(soft_limit_f32_to_i16(0.0), 0);
        assert_eq!(soft_limit_f32_to_i16(0.5), 16384);
        assert_eq!(soft_limit_f32_to_i16(-0.5), -16384);
        assert_eq!(soft_limit_f32_to_i16(f32::NAN), 0);

        let high = soft_limit_f32_to_i16(1.0);
        let boosted = soft_limit_f32_to_i16(2.5);
        assert!(high > 30_000 && high < i16::MAX);
        assert!(boosted >= high);
        assert!(soft_limit_f32_to_i16(-2.5) >= -i16::MAX);
    }
}
