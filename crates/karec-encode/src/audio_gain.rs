//! Lock-free live software recording gain state and soft-knee PCM conversion.
//!
//! Adjusts captured desktop and microphone levels purely inside Karec's encoding pipeline
//! without touching OS mixer or hardware microphone settings.

use std::sync::atomic::{AtomicU8, Ordering};

use karec_core::KarecConfig;

/// Shared live recording volume percentages (`0..=200`, where `100` is unity gain).
#[derive(Debug)]
pub struct AudioGainState {
    desktop_pct: AtomicU8,
    mic_pct: AtomicU8,
}

impl AudioGainState {
    pub fn new(desktop_pct: u8, mic_pct: u8) -> Self {
        Self {
            desktop_pct: AtomicU8::new(desktop_pct.min(KarecConfig::MAX_AUDIO_VOLUME_PCT)),
            mic_pct: AtomicU8::new(mic_pct.min(KarecConfig::MAX_AUDIO_VOLUME_PCT)),
        }
    }

    pub fn set(&self, desktop_pct: u8, mic_pct: u8) {
        self.desktop_pct.store(
            desktop_pct.min(KarecConfig::MAX_AUDIO_VOLUME_PCT),
            Ordering::Relaxed,
        );
        self.mic_pct.store(
            mic_pct.min(KarecConfig::MAX_AUDIO_VOLUME_PCT),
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
    pct.min(KarecConfig::MAX_AUDIO_VOLUME_PCT) as f32 / 100.0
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
        let gains = AudioGainState::new(90, 250);
        assert_eq!(gains.desktop_pct(), 90);
        assert_eq!(gains.mic_pct(), KarecConfig::MAX_AUDIO_VOLUME_PCT);
        assert!((gains.desktop_gain() - 0.9).abs() < 1e-6);
        assert!((gains.mic_gain() - 2.0).abs() < 1e-6);

        gains.set(0, 145);
        assert_eq!(gains.desktop_pct(), 0);
        assert_eq!(gains.mic_pct(), 145);
        assert!((gains.mic_gain() - 1.45).abs() < 1e-6);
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
