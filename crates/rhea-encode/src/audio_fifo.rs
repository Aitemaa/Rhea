//! Jitter-absorbing stereo FIFO between bursty device capture and fixed-size encoder blocks.

use std::collections::VecDeque;

pub type StereoFrame = (f32, f32);

/// Delay kept between capture and encode (64 ms at 48 kHz) so late packets do not leave gaps.
pub const CUSHION_FRAMES: usize = 3_072;
const MAX_FRAMES: usize = 48_000;
const DRIFT_BAND_FRAMES: usize = 1_536;
const FADE_FRAMES: usize = 128;

#[derive(Debug, Default)]
pub struct AudioFifo {
    frames: VecDeque<StereoFrame>,
    playing: bool,
    waited_frames: usize,
    underruns: u64,
}

impl AudioFifo {
    pub fn push(&mut self, frame: StereoFrame) {
        self.frames.push_back(frame);
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn reset(&mut self) {
        self.frames.clear();
        self.playing = false;
        self.waited_frames = 0;
    }

    pub fn trim_overflow(&mut self) {
        if self.frames.len() > MAX_FRAMES {
            let excess = self.frames.len() - CUSHION_FRAMES;
            self.frames.drain(..excess);
        }
    }

    pub fn take_underruns(&mut self) -> u64 {
        std::mem::take(&mut self.underruns)
    }

    /// Fills `out`, holding back until the cushion has built up and stretching by one sample
    /// per block when the device clock drifts from the wall clock.
    pub fn pop_block(&mut self, out: &mut [StereoFrame]) {
        let block = out.len();
        let mut fade_in = false;
        if !self.playing {
            let ready =
                self.frames.len() >= block + CUSHION_FRAMES || self.waited_frames >= CUSHION_FRAMES;
            if self.frames.is_empty() || !ready {
                if !self.frames.is_empty() {
                    self.waited_frames += block;
                }
                out.fill((0.0, 0.0));
                return;
            }
            self.playing = true;
            self.waited_frames = 0;
            fade_in = true;
        }

        let available = self.frames.len();
        if available < block {
            self.drain_tail(out, available);
        } else {
            let target = block + CUSHION_FRAMES;
            let take = if available > target + DRIFT_BAND_FRAMES {
                block + 1
            } else if available + DRIFT_BAND_FRAMES < target {
                block - 1
            } else {
                block
            };
            self.pop_stretched(out, take);
        }
        if fade_in {
            for (i, f) in out.iter_mut().take(FADE_FRAMES).enumerate() {
                scale(f, i as f32 / FADE_FRAMES as f32);
            }
        }
    }

    fn drain_tail(&mut self, out: &mut [StereoFrame], available: usize) {
        for slot in out.iter_mut() {
            *slot = self.frames.pop_front().unwrap_or((0.0, 0.0));
        }
        let fade = available.min(FADE_FRAMES);
        for i in 0..fade {
            scale(&mut out[available - 1 - i], i as f32 / fade as f32);
        }
        self.playing = false;
        self.waited_frames = 0;
        self.underruns += 1;
    }

    fn pop_stretched(&mut self, out: &mut [StereoFrame], take: usize) {
        if take == out.len() {
            for (slot, frame) in out.iter_mut().zip(self.frames.drain(..take)) {
                *slot = frame;
            }
            return;
        }
        let step = take as f64 / out.len() as f64;
        let last = self.frames.len() - 1;
        for (i, slot) in out.iter_mut().enumerate() {
            let pos = i as f64 * step;
            let idx = pos as usize;
            let t = (pos - idx as f64) as f32;
            let a = self.frames[idx.min(last)];
            let b = self.frames[(idx + 1).min(last)];
            *slot = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        }
        self.frames.drain(..take);
    }
}

fn scale(frame: &mut StereoFrame, gain: f32) {
    frame.0 *= gain;
    frame.1 *= gain;
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: usize = 1024;

    /// Feeds a sine in 10 ms packets while popping blocks on schedule; returns output and FIFO.
    fn simulate(
        seconds: usize,
        device_rate: f64,
        delivery_delay: impl Fn(usize) -> usize,
    ) -> (Vec<f32>, AudioFifo) {
        let mut fifo = AudioFifo::default();
        let mut out = Vec::new();
        let mut captured = 0usize;
        let mut encoded = 0usize;
        let mut block = [(0.0, 0.0); BLOCK];
        let mut delivered_until = 0usize;
        for tick in 0..(seconds * 125) {
            let now = tick * 384;
            delivered_until = delivered_until.max(now.saturating_sub(delivery_delay(tick)));
            let device_pos = (delivered_until as f64 * device_rate / 48_000.0) as usize;
            while captured + 480 <= device_pos {
                for _ in 0..480 {
                    let phase = captured as f64 * 440.0 * std::f64::consts::TAU / 48_000.0;
                    let s = phase.sin() as f32;
                    fifo.push((s * 0.5, s * 0.5));
                    captured += 1;
                }
            }
            fifo.trim_overflow();
            while encoded + BLOCK + CUSHION_FRAMES <= now {
                fifo.pop_block(&mut block);
                out.extend(block.iter().map(|f| f.0));
                encoded += BLOCK;
            }
        }
        (out, fifo)
    }

    fn largest_step(samples: &[f32]) -> f32 {
        samples
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    }

    const MAX_SINE_STEP: f32 = 0.5 * 440.0 * std::f32::consts::TAU / 48_000.0 * 1.02;

    #[test]
    fn late_packets_do_not_leave_gaps() {
        let (out, mut fifo) =
            simulate(30, 48_000.0, |tick| if tick % 40 < 5 { 2_400 } else { 480 });
        assert_eq!(fifo.take_underruns(), 0);
        assert!(largest_step(&out) <= MAX_SINE_STEP);
    }

    #[test]
    fn device_clock_drift_is_absorbed_without_clicks() {
        for rate in [48_000.0 * 0.9992, 48_000.0 * 1.0008] {
            let (out, mut fifo) = simulate(90, rate, |_| 480);
            assert_eq!(fifo.take_underruns(), 0, "rate {rate}");
            assert!(largest_step(&out) <= MAX_SINE_STEP, "rate {rate}");
            assert!(fifo.len() < CUSHION_FRAMES + 3 * DRIFT_BAND_FRAMES);
        }
    }

    #[test]
    fn short_sound_is_released_on_time_even_below_the_cushion() {
        let mut fifo = AudioFifo::default();
        for _ in 0..600 {
            fifo.push((0.5, 0.5));
        }
        let mut block = [(0.0, 0.0); BLOCK];
        for _ in 0..3 {
            fifo.pop_block(&mut block);
            assert!(block.iter().all(|f| f.0 == 0.0));
        }
        fifo.pop_block(&mut block);
        assert!(block[..600].iter().any(|f| f.0 == 0.5));
        assert!(fifo.is_empty());
    }

    #[test]
    fn real_starvation_fades_out_and_is_counted() {
        let mut fifo = AudioFifo::default();
        for _ in 0..(BLOCK + CUSHION_FRAMES + 300) {
            fifo.push((0.5, 0.5));
        }
        let mut out = Vec::new();
        let mut block = [(0.0, 0.0); BLOCK];
        for _ in 0..6 {
            fifo.pop_block(&mut block);
            out.extend(block.iter().map(|f| f.0));
        }
        assert!(largest_step(&out) <= 0.01);
        assert_eq!(fifo.take_underruns(), 1);
    }
}
