//! Capture health measurements and the plain-language diagnosis derived from them.

use std::fmt::Write;

const BACKLOG_FRAMES: usize = 4;
const STILL_SCREEN_FRAMES: u64 = 4;

/// Longest time each part of the capture loop took, in microseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StageTimes {
    pub acquire_us: u64,
    pub convert_us: u64,
    pub encoder_us: u64,
    pub store_us: u64,
}

impl StageTimes {
    pub fn max(self, other: Self) -> Self {
        Self {
            acquire_us: self.acquire_us.max(other.acquire_us),
            convert_us: self.convert_us.max(other.convert_us),
            encoder_us: self.encoder_us.max(other.encoder_us),
            store_us: self.store_us.max(other.store_us),
        }
    }
}

/// Everything measured over one logging window.
#[derive(Debug, Clone, Default)]
pub struct CaptureWindow {
    pub seconds: f32,
    pub target_fps: u32,
    pub encoded_frames: u32,
    /// Images the desktop presented, including ones between captured frames.
    pub screen_updates: u64,
    pub new_frames: u64,
    pub repeated_frames: u64,
    pub longest_repeat_run: u64,
    pub dropped_frames: u64,
    pub max_backlog: usize,
    pub max_late_us: u64,
    /// Longest time from a frame being due to its encoded packet arriving.
    pub max_latency_us: u64,
    pub stages: StageTimes,
    pub surfaces: usize,
    pub reordered_outputs: u64,
    pub audio_gaps: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finding {
    EncoderBehind,
    CaptureLate,
    ScreenStill,
    AudioGap,
    FramesReordered,
    CaptureInterrupted,
    CaptureStuck,
}

impl Finding {
    pub const ALL: [Self; 7] = [
        Self::CaptureStuck,
        Self::CaptureInterrupted,
        Self::EncoderBehind,
        Self::CaptureLate,
        Self::AudioGap,
        Self::FramesReordered,
        Self::ScreenStill,
    ];

    pub const fn tag(self) -> &'static str {
        match self {
            Self::EncoderBehind => "!encoder_behind",
            Self::CaptureLate => "!capture_late",
            Self::ScreenStill => "!screen_still",
            Self::AudioGap => "!audio_gap",
            Self::FramesReordered => "!frames_reordered",
            Self::CaptureInterrupted => "!capture_interrupted",
            Self::CaptureStuck => "!capture_stuck",
        }
    }

    pub const fn explanation(self) -> &'static str {
        match self {
            Self::EncoderBehind => {
                "The GPU video encoder could not keep up. Try a lower resolution or bitrate, or cap the game's FPS."
            }
            Self::CaptureLate => {
                "Rhea woke up or finished a frame late. Compare acquire/convert/encoder/store: a large one names the slow step. If all are small, Windows did not give Rhea CPU time."
            }
            Self::ScreenStill => {
                "Windows delivered no new image for several frames. Normal on a still desktop. During gameplay the game itself paused, or if it looked smooth to you, Windows held frames back from Rhea."
            }
            Self::AudioGap => {
                "Sound arrived too late or stopped, leaving a gap. Normal when nothing is playing."
            }
            Self::FramesReordered => {
                "The encoder produced B-frames although they were turned off. Some players handle these badly."
            }
            Self::CaptureInterrupted => {
                "Windows or the GPU driver interrupted capture (fullscreen switch, lock screen, driver reset). The log line gives the exact error."
            }
            Self::CaptureStuck => {
                "Capture froze inside one step, usually a GPU driver call that did not return."
            }
        }
    }
}

impl CaptureWindow {
    pub fn findings(&self) -> Vec<Finding> {
        let period_us = 1_000_000 / u64::from(self.target_fps.max(1));
        [
            (Finding::EncoderBehind, self.max_backlog >= BACKLOG_FRAMES),
            (Finding::CaptureLate, self.max_late_us > period_us),
            (Finding::AudioGap, self.audio_gaps > 0),
            (Finding::FramesReordered, self.reordered_outputs > 0),
            (
                Finding::ScreenStill,
                self.longest_repeat_run >= STILL_SCREEN_FRAMES,
            ),
        ]
        .into_iter()
        .filter_map(|(finding, hit)| hit.then_some(finding))
        .collect()
    }

    pub fn to_line(&self) -> String {
        let secs = self.seconds.max(0.001);
        let ms = |us: u64| us as f32 / 1000.0;
        let mut line = format!(
            "capture fps={:.1} screen_fps={:.0} new={} repeated={} still_run={} dropped={} backlog={} late_ms={:.1} acquire_ms={:.1} convert_ms={:.1} encoder_ms={:.1} store_ms={:.1} latency_ms={:.1} surfaces={} reordered={} audio_gaps={}",
            self.encoded_frames as f32 / secs,
            self.screen_updates as f32 / secs,
            self.new_frames,
            self.repeated_frames,
            self.longest_repeat_run,
            self.dropped_frames,
            self.max_backlog,
            ms(self.max_late_us),
            ms(self.stages.acquire_us),
            ms(self.stages.convert_us),
            ms(self.stages.encoder_us),
            ms(self.stages.store_us),
            ms(self.max_latency_us),
            self.surfaces,
            self.reordered_outputs,
            self.audio_gaps,
        );
        for finding in self.findings() {
            let _ = write!(line, " {}", finding.tag());
        }
        line
    }
}

/// Counts diagnosis tags in log text and explains them, most serious first.
pub fn summarize_log(text: &str) -> String {
    let mut out = String::new();
    for finding in Finding::ALL {
        let hits: Vec<&str> = text
            .lines()
            .filter(|l| l.split_whitespace().any(|w| w == finding.tag()))
            .collect();
        let (Some(first), Some(last)) = (hits.first(), hits.last()) else {
            continue;
        };
        let time = |l: &str| l.split_whitespace().next().unwrap_or("?").to_string();
        let _ = writeln!(
            out,
            "  {} x{} (first {}, last {})\n    {}",
            finding.tag(),
            hits.len(),
            time(first),
            time(last),
            finding.explanation()
        );
    }
    if out.is_empty() {
        out.push_str("  No capture problems recorded.\n");
    }
    out
}

/// Describes missing frames inside a saved clip from its presentation times.
pub fn describe_clip(pts_us: &[u64], fps: u32) -> String {
    const MAX_LISTED: usize = 8;
    let period_us = 1_000_000 / u64::from(fps.max(1));
    let mut sorted = pts_us.to_vec();
    sorted.sort_unstable();
    let gaps: Vec<(u64, u64)> = sorted
        .windows(2)
        .map(|w| (w[0], w[1] - w[0]))
        .filter(|&(_, gap)| gap * 2 > period_us * 3)
        .collect();
    let mut line = format!("frames={} gaps={}", sorted.len(), gaps.len());
    for (at, gap) in gaps.iter().take(MAX_LISTED) {
        let _ = write!(
            line,
            " [{:.1}s: {} ms]",
            *at as f32 / 1_000_000.0,
            gap / 1000
        );
    }
    if gaps.len() > MAX_LISTED {
        line.push_str(" ...");
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn healthy() -> CaptureWindow {
        CaptureWindow {
            seconds: 1.0,
            target_fps: 60,
            encoded_frames: 60,
            screen_updates: 165,
            new_frames: 60,
            max_backlog: 1,
            max_late_us: 900,
            surfaces: 4,
            ..CaptureWindow::default()
        }
    }

    #[test]
    fn healthy_window_has_no_findings() {
        let w = healthy();
        assert!(w.findings().is_empty());
        assert!(w.to_line().starts_with("capture fps=60.0 screen_fps=165"));
        assert!(!w.to_line().contains('!'));
    }

    #[test]
    fn still_screen_is_not_blamed_on_the_recorder() {
        let w = CaptureWindow {
            screen_updates: 20,
            new_frames: 20,
            repeated_frames: 40,
            longest_repeat_run: 30,
            ..healthy()
        };
        assert_eq!(w.findings(), vec![Finding::ScreenStill]);
    }

    #[test]
    fn slow_encoder_and_slow_capture_are_told_apart() {
        let encoder = CaptureWindow {
            max_backlog: 9,
            ..healthy()
        };
        assert_eq!(encoder.findings(), vec![Finding::EncoderBehind]);
        let capture = CaptureWindow {
            max_late_us: 40_000,
            ..healthy()
        };
        assert_eq!(capture.findings(), vec![Finding::CaptureLate]);
    }

    #[test]
    fn summary_counts_tagged_lines_and_explains_them() {
        let behind = CaptureWindow {
            max_backlog: 9,
            ..healthy()
        }
        .to_line();
        let log = format!(
            "10:00:01.000 {behind}\n10:00:02.000 {}\n10:00:09.000 {behind}\n",
            healthy().to_line()
        );
        let summary = summarize_log(&log);
        assert!(
            summary.contains("!encoder_behind x2 (first 10:00:01.000, last 10:00:09.000)"),
            "{summary}"
        );
        assert!(!summary.contains("!capture_late"));
        assert!(summarize_log("").contains("No capture problems"));
    }

    #[test]
    fn clip_description_lists_missing_frames_only() {
        let mut pts: Vec<u64> = (0..120u64).map(|i| i * 16_667).collect();
        assert_eq!(describe_clip(&pts, 60), "frames=120 gaps=0");
        pts.drain(60..66);
        assert_eq!(describe_clip(&pts, 60), "frames=114 gaps=1 [1.0s: 116 ms]");
    }
}
