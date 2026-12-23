//! Frame deadline clock and GPU surface bookkeeping for the Windows capture pipeline.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

const MAX_FRAMES_BEHIND: u32 = 2;
const PTS_MATCH_TOLERANCE_100NS: i64 = 10_000;
const STALE_PTS_100NS: i64 = 10_000_000;

/// Fixed-rate deadline clock: every tick is exactly one frame period after the previous one.
#[derive(Debug)]
pub struct FrameClock {
    due: Instant,
    period: Duration,
}

impl FrameClock {
    pub fn new(fps: u32, start: Instant) -> Self {
        Self {
            due: start,
            period: Duration::from_nanos(1_000_000_000 / u64::from(fps.max(1))),
        }
    }

    pub fn due(&self) -> Instant {
        self.due
    }

    pub fn period(&self) -> Duration {
        self.period
    }

    pub fn restart(&mut self, now: Instant) {
        self.due = now;
    }

    /// Moves to the next deadline and returns how many deadlines were skipped to catch up.
    pub fn advance(&mut self, now: Instant) -> u64 {
        self.due += self.period;
        let behind = now.saturating_duration_since(self.due);
        if behind <= self.period * MAX_FRAMES_BEHIND {
            return 0;
        }
        let skip = (behind.as_nanos() / self.period.as_nanos()) as u32;
        self.due += self.period * skip;
        u64::from(skip)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotChoice {
    Free(usize),
    /// Every existing slot is busy; the caller should allocate this new index.
    Grow(usize),
    Exhausted,
}

/// Tracks which GPU surfaces are still queued for, or being read by, the encoder.
#[derive(Debug)]
pub struct SlotTracker {
    len: usize,
    max: usize,
    busy: VecDeque<(usize, i64)>,
}

impl SlotTracker {
    pub fn new(len: usize, max: usize) -> Self {
        Self {
            len,
            max: max.max(len),
            busy: VecDeque::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn choose(&self) -> SlotChoice {
        let free = (0..self.len).find(|i| !self.busy.iter().any(|(slot, _)| slot == i));
        match free {
            Some(slot) => SlotChoice::Free(slot),
            None if self.len < self.max => SlotChoice::Grow(self.len),
            None => SlotChoice::Exhausted,
        }
    }

    pub fn grown(&mut self) {
        self.len += 1;
    }

    pub fn mark_busy(&mut self, slot: usize, pts_100ns: i64) {
        self.busy.push_back((slot, pts_100ns));
    }

    /// Releases the frame that was just encoded, plus any the encoder silently dropped long ago.
    pub fn complete(&mut self, pts_100ns: i64) {
        self.busy.retain(|&(_, pts)| {
            (pts - pts_100ns).abs() > PTS_MATCH_TOLERANCE_100NS && pts > pts_100ns - STALE_PTS_100NS
        });
    }

    /// Recovers a slot when the encoder never reports matching timestamps.
    pub fn release_oldest(&mut self) -> Option<usize> {
        let (slot, _) = self.busy.pop_front()?;
        self.busy.retain(|&(s, _)| s != slot);
        Some(slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: i64 = 166_666;

    #[test]
    fn clock_keeps_exact_cadence_through_small_delays() {
        let t0 = Instant::now();
        let mut clock = FrameClock::new(60, t0);
        for i in 1..=600u32 {
            let late = Duration::from_millis(u64::from(i % 5) * 7);
            assert_eq!(clock.advance(clock.due() + late), 0);
            assert_eq!(clock.due(), t0 + clock.period() * i);
        }
    }

    #[test]
    fn clock_skips_whole_frames_after_a_long_stall() {
        let t0 = Instant::now();
        let mut clock = FrameClock::new(60, t0);
        let period = clock.period();
        assert_eq!(clock.advance(t0 + period * 11), 10);
        assert_eq!(clock.due(), t0 + period * 11);
    }

    #[test]
    fn slots_are_never_handed_out_while_the_encoder_holds_them() {
        let mut slots = SlotTracker::new(4, 12);
        let mut in_encoder: VecDeque<(usize, i64)> = VecDeque::new();
        for frame in 0..200i64 {
            let pts = frame * FRAME;
            let slot = match slots.choose() {
                SlotChoice::Free(s) => s,
                SlotChoice::Grow(s) => {
                    slots.grown();
                    s
                }
                SlotChoice::Exhausted => panic!("exhausted at frame {frame}"),
            };
            assert!(in_encoder.iter().all(|&(s, _)| s != slot));
            slots.mark_busy(slot, pts);
            in_encoder.push_back((slot, pts));
            if in_encoder.len() > 7 {
                let (_, done) = in_encoder.pop_front().unwrap();
                slots.complete(done);
            }
        }
        assert_eq!(slots.len(), 8);
    }

    #[test]
    fn repeated_frame_keeps_its_slot_busy_until_the_last_copy_is_encoded() {
        let mut slots = SlotTracker::new(1, 1);
        slots.mark_busy(0, 0);
        slots.mark_busy(0, FRAME);
        slots.complete(0);
        assert_eq!(slots.choose(), SlotChoice::Exhausted);
        slots.complete(FRAME);
        assert_eq!(slots.choose(), SlotChoice::Free(0));
    }

    #[test]
    fn out_of_order_output_only_releases_its_own_frame() {
        let mut slots = SlotTracker::new(3, 3);
        for i in 0..3 {
            slots.mark_busy(i, i as i64 * FRAME);
        }
        slots.complete(2 * FRAME);
        assert_eq!(slots.choose(), SlotChoice::Free(2));
    }

    #[test]
    fn slots_recover_when_the_encoder_reports_no_timestamps() {
        let mut slots = SlotTracker::new(2, 2);
        slots.mark_busy(0, 50 * FRAME);
        slots.mark_busy(1, 51 * FRAME);
        slots.complete(0);
        assert_eq!(slots.choose(), SlotChoice::Exhausted);
        assert_eq!(slots.release_oldest(), Some(0));
        assert_eq!(slots.choose(), SlotChoice::Free(0));
    }
}
