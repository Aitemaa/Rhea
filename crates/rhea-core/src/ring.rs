//! Strictly bounded compressed GOP ring buffer for instant replay.

use std::collections::VecDeque;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Video,
    AudioDesktop,
    AudioMic,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedPacket {
    pub track: TrackKind,
    pub pts_us: u64,
    pub dts_us: u64,
    pub duration_us: u32,
    pub is_keyframe: bool,
    pub data: Arc<[u8]>,
}

#[derive(Debug, Clone)]
pub struct RingSnapshot {
    pub video: Vec<EncodedPacket>,
    pub audio_desktop: Vec<EncodedPacket>,
    pub audio_mic: Vec<EncodedPacket>,
    pub duration_us: u64,
}

#[derive(Debug, Clone)]
struct VideoGop {
    start_pts_us: u64,
    end_pts_us: u64,
    bytes: usize,
    packets: Vec<EncodedPacket>,
}

/// Keeps compressed video GOPs (starting on IDR keyframes) and aligned audio packets
/// strictly bounded by both memory (`max_bytes`) and time (`max_duration_us`).
#[derive(Debug)]
pub struct GopRingBuffer {
    max_bytes: usize,
    max_duration_us: u64,
    gops: VecDeque<VideoGop>,
    audio_desktop: VecDeque<EncodedPacket>,
    audio_mic: VecDeque<EncodedPacket>,
    video_bytes: usize,
    audio_bytes: usize,
}

impl GopRingBuffer {
    pub fn new(max_bytes: usize, max_duration_secs: u32) -> Self {
        Self {
            max_bytes: max_bytes.max(1024 * 1024),
            max_duration_us: (max_duration_secs.max(1) as u64) * 1_000_000,
            gops: VecDeque::new(),
            audio_desktop: VecDeque::new(),
            audio_mic: VecDeque::new(),
            video_bytes: 0,
            audio_bytes: 0,
        }
    }

    pub fn reconfigure(&mut self, max_bytes: usize, max_duration_secs: u32) {
        self.max_bytes = max_bytes.max(1024 * 1024);
        self.max_duration_us = (max_duration_secs.max(1) as u64) * 1_000_000;
        self.evict_excess();
    }

    pub fn clear(&mut self) {
        self.gops.clear();
        self.audio_desktop.clear();
        self.audio_mic.clear();
        self.video_bytes = 0;
        self.audio_bytes = 0;
    }

    pub fn used_bytes(&self) -> usize {
        self.video_bytes + self.audio_bytes
    }

    pub fn capacity_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn gop_count(&self) -> usize {
        self.gops.len()
    }

    pub fn duration_us(&self) -> u64 {
        let Some(first) = self.gops.front() else {
            return 0;
        };
        let Some(last) = self.gops.back() else {
            return 0;
        };
        last.end_pts_us.saturating_sub(first.start_pts_us)
    }

    pub fn push(&mut self, packet: EncodedPacket) {
        match packet.track {
            TrackKind::Video => self.push_video(packet),
            TrackKind::AudioDesktop => self.push_audio(packet, false),
            TrackKind::AudioMic => self.push_audio(packet, true),
        }
        self.evict_excess();
    }

    fn push_video(&mut self, packet: EncodedPacket) {
        let pkt_bytes = packet.data.len();
        let pkt_end = packet.pts_us.saturating_add(packet.duration_us as u64);

        if packet.is_keyframe || self.gops.is_empty() {
            // Drop orphan non-keyframes before the very first IDR frame.
            if !packet.is_keyframe && self.gops.is_empty() {
                return;
            }
            self.gops.push_back(VideoGop {
                start_pts_us: packet.pts_us,
                end_pts_us: pkt_end,
                bytes: pkt_bytes,
                packets: vec![packet],
            });
            self.video_bytes += pkt_bytes;
        } else if let Some(last) = self.gops.back_mut() {
            last.end_pts_us = last.end_pts_us.max(pkt_end);
            last.bytes += pkt_bytes;
            last.packets.push(packet);
            self.video_bytes += pkt_bytes;
        }
    }

    fn push_audio(&mut self, packet: EncodedPacket, is_mic: bool) {
        let len = packet.data.len();
        if is_mic {
            self.audio_mic.push_back(packet);
        } else {
            self.audio_desktop.push_back(packet);
        }
        self.audio_bytes += len;
    }

    fn evict_excess(&mut self) {
        // Keep at least one GOP when possible, but never exceed max_bytes by more than one active GOP.
        while self.gops.len() > 1 {
            let over_bytes = self.used_bytes() > self.max_bytes;
            let over_time = if let (Some(first), Some(last)) = (self.gops.front(), self.gops.back())
            {
                // Keep 1 extra GOP slack (~2s) so snapshot_for_window always covers the full window.
                let slack_us = 2_500_000;
                last.end_pts_us.saturating_sub(first.start_pts_us)
                    > self.max_duration_us.saturating_add(slack_us)
            } else {
                false
            };

            if !over_bytes && !over_time {
                break;
            }

            if let Some(removed) = self.gops.pop_front() {
                self.video_bytes = self.video_bytes.saturating_sub(removed.bytes);
            }
        }

        // Trim audio older than the earliest retained video keyframe (or over byte cap when no video yet).
        if let Some(first_gop) = self.gops.front() {
            let cutoff = first_gop.start_pts_us;
            Self::trim_audio_before(&mut self.audio_desktop, cutoff, &mut self.audio_bytes);
            Self::trim_audio_before(&mut self.audio_mic, cutoff, &mut self.audio_bytes);
        } else {
            while self.audio_bytes > self.max_bytes {
                if let Some(p) = self.audio_desktop.pop_front() {
                    self.audio_bytes = self.audio_bytes.saturating_sub(p.data.len());
                } else if let Some(p) = self.audio_mic.pop_front() {
                    self.audio_bytes = self.audio_bytes.saturating_sub(p.data.len());
                } else {
                    break;
                }
            }
        }
    }

    fn trim_audio_before(
        queue: &mut VecDeque<EncodedPacket>,
        cutoff_us: u64,
        audio_bytes: &mut usize,
    ) {
        while let Some(front) = queue.front() {
            if front.pts_us.saturating_add(front.duration_us as u64) < cutoff_us {
                if let Some(removed) = queue.pop_front() {
                    *audio_bytes = audio_bytes.saturating_sub(removed.data.len());
                }
            } else {
                break;
            }
        }
    }

    /// Extracts an IDR-aligned snapshot covering up to `window_secs`, normalized to start at PTS = 0.
    pub fn snapshot(&self, window_secs: u32) -> Option<RingSnapshot> {
        let last = self.gops.back()?;
        let window_us = (window_secs.max(1) as u64) * 1_000_000;
        let target_start = last.end_pts_us.saturating_sub(window_us);

        // Pick the latest GOP whose start_pts_us <= target_start so the clip covers the requested window.
        let mut start_idx = 0usize;
        for (i, gop) in self.gops.iter().enumerate() {
            if gop.start_pts_us <= target_start {
                start_idx = i;
            } else {
                break;
            }
        }

        let base_pts = self.gops[start_idx].start_pts_us;
        let mut video = Vec::new();
        for gop in self.gops.iter().skip(start_idx) {
            for pkt in &gop.packets {
                let mut cloned = pkt.clone();
                cloned.pts_us = cloned.pts_us.saturating_sub(base_pts);
                cloned.dts_us = cloned.dts_us.saturating_sub(base_pts);
                video.push(cloned);
            }
        }

        let audio_desktop = Self::slice_audio(&self.audio_desktop, base_pts);
        let audio_mic = Self::slice_audio(&self.audio_mic, base_pts);
        let duration_us = last.end_pts_us.saturating_sub(base_pts);

        Some(RingSnapshot {
            video,
            audio_desktop,
            audio_mic,
            duration_us,
        })
    }

    fn slice_audio(queue: &VecDeque<EncodedPacket>, base_pts: u64) -> Vec<EncodedPacket> {
        queue
            .iter()
            .filter(|p| p.pts_us >= base_pts)
            .map(|p| {
                let mut c = p.clone();
                c.pts_us = c.pts_us.saturating_sub(base_pts);
                c.dts_us = c.dts_us.saturating_sub(base_pts);
                c
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_video(pts_ms: u64, key: bool, size: usize) -> EncodedPacket {
        EncodedPacket {
            track: TrackKind::Video,
            pts_us: pts_ms * 1000,
            dts_us: pts_ms * 1000,
            duration_us: 16_667,
            is_keyframe: key,
            data: vec![0xAA; size].into(),
        }
    }

    fn mk_audio(pts_ms: u64, size: usize) -> EncodedPacket {
        EncodedPacket {
            track: TrackKind::AudioDesktop,
            pts_us: pts_ms * 1000,
            dts_us: pts_ms * 1000,
            duration_us: 21_333,
            is_keyframe: true,
            data: vec![0x55; size].into(),
        }
    }

    #[test]
    fn drops_orphan_non_keyframes_before_first_idr() {
        let mut ring = GopRingBuffer::new(2 * 1024 * 1024, 15);
        ring.push(mk_video(0, false, 500));
        assert_eq!(ring.gop_count(), 0);
        ring.push(mk_video(16, true, 1000));
        assert_eq!(ring.gop_count(), 1);
    }

    #[test]
    fn evicts_oldest_whole_gop_on_byte_cap() {
        let mut ring = GopRingBuffer::new(1024 * 1024, 60);
        // Push 4 GOPs of 400 KB each -> should keep at most 2 GOPs (~800 KB <= 1 MiB)
        for g in 0..4u64 {
            ring.push(mk_video(g * 2000, true, 300_000));
            ring.push(mk_video(g * 2000 + 33, false, 100_000));
            ring.push(mk_audio(g * 2000, 1024));
        }
        assert!(ring.used_bytes() <= ring.capacity_bytes());
        assert_eq!(ring.gop_count(), 2);

        let snap = ring.snapshot(30).expect("snapshot should exist");
        assert!(snap.video[0].is_keyframe);
        assert_eq!(snap.video[0].pts_us, 0);
        assert!(!snap.audio_desktop.is_empty());
        assert_eq!(snap.audio_desktop[0].pts_us, 0);
    }

    #[test]
    fn snapshot_slices_requested_window_from_idr() {
        let mut ring = GopRingBuffer::new(16 * 1024 * 1024, 30);
        for g in 0..10u64 {
            ring.push(mk_video(g * 2000, true, 4096));
            ring.push(mk_video(g * 2000 + 1000, false, 2048));
        }
        // Last packet ends around 19.016 s. Asking for 5 s should start at GOP t=14s.
        let snap = ring.snapshot(5).expect("snapshot");
        assert!(snap.video[0].is_keyframe);
        assert_eq!(snap.video[0].pts_us, 0);
        assert!(snap.duration_us >= 5_000_000);
        assert!(snap.duration_us <= 7_100_000);
    }
}
