//! Pure-Rust ISO BMFF (`.mp4`) muxer for faststart instant replays and crash-safe fragmented recordings.

use std::fmt;
use std::io::{self, Write};
use std::sync::Arc;

use rhea_core::{EncodedPacket, RingSnapshot, TrackKind, VideoCodec};

const VIDEO_TIMESCALE: u32 = 90_000;
const AUDIO_TIMESCALE: u32 = 48_000;

#[derive(Debug)]
pub enum MuxError {
    EmptyVideoStream,
    MissingCodecHeaders(&'static str),
    Io(io::Error),
}

impl fmt::Display for MuxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyVideoStream => f.write_str("cannot mux MP4 without video packets"),
            Self::MissingCodecHeaders(msg) => write!(f, "missing codec headers: {msg}"),
            Self::Io(e) => write!(f, "I/O error while muxing MP4: {e}"),
        }
    }
}

impl std::error::Error for MuxError {}

impl From<io::Error> for MuxError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodec {
    AacLc,
    Opus,
}

#[derive(Debug, Clone)]
pub struct AudioTrackConfig {
    pub codec: AudioCodec,
    pub sample_rate: u32,
    pub channels: u16,
    /// Optional explicit AudioSpecificConfig (e.g., 2-byte AAC-LC config `[0x11, 0x90]` for 48kHz stereo).
    pub config: Vec<u8>,
}

impl Default for AudioTrackConfig {
    fn default() -> Self {
        Self {
            codec: AudioCodec::AacLc,
            sample_rate: 48_000,
            channels: 2,
            // AAC-LC (objectType=2), 48kHz (idx=3), 2ch -> 00010 0011 0010 000 = 0x11 0x90
            config: vec![0x11, 0x90],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VideoColor {
    #[default]
    Unspecified,
    Bt709Limited,
}

#[derive(Debug, Clone)]
pub struct VideoTrackConfig {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub color: VideoColor,
}

struct PreparedSample {
    size: u32,
    duration_ticks: u32,
    composition_offset: i32,
    is_keyframe: bool,
    offset_in_mdat: u64,
}

enum VideoCodecBox {
    AvcC {
        sps: Vec<u8>,
        pps: Vec<u8>,
    },
    HvcC {
        vps: Vec<u8>,
        sps: Vec<u8>,
        pps: Vec<u8>,
    },
    Av1C {
        config_obus: Vec<u8>,
    },
}

fn us_to_ticks(us: u64, timescale: u32) -> u64 {
    ((us as u128 * timescale as u128 + 500_000) / 1_000_000) as u64
}

/// Derives `(duration, composition offset)` per sample from presentation times in decode order.
/// Offsets are non-zero only when the encoder emitted reordered (B) frames.
fn video_timing(pts_us: &[u64], end_us: u64) -> Vec<(u32, i32)> {
    let pts: Vec<u64> = pts_us
        .iter()
        .map(|&us| us_to_ticks(us, VIDEO_TIMESCALE))
        .collect();
    let mut dts = pts.clone();
    dts.sort_unstable();
    for i in 1..dts.len() {
        dts[i] = dts[i].max(dts[i - 1] + 1);
    }
    let end = us_to_ticks(end_us, VIDEO_TIMESCALE);
    (0..pts.len())
        .map(|i| {
            let next = dts.get(i + 1).copied().unwrap_or(end);
            let duration = next.saturating_sub(dts[i]).max(1) as u32;
            (duration, (pts[i] as i64 - dts[i] as i64) as i32)
        })
        .collect()
}

/// Splits an Annex-B bitstream (`00 00 01` or `00 00 00 01` start codes) into raw NAL units.
pub fn split_annex_b(data: &[u8]) -> Vec<&[u8]> {
    let mut nals = Vec::new();
    let len = data.len();
    let mut i = 0;
    let mut nal_start: Option<usize> = None;

    while i + 2 < len {
        let sc_len = if i + 3 < len
            && data[i] == 0
            && data[i + 1] == 0
            && data[i + 2] == 0
            && data[i + 3] == 1
        {
            Some(4)
        } else if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            Some(3)
        } else {
            None
        };

        if let Some(sc) = sc_len {
            if let Some(start) = nal_start
                && start < i
            {
                nals.push(&data[start..i]);
            }
            i += sc;
            nal_start = Some(i);
        } else {
            i += 1;
        }
    }

    if let Some(start) = nal_start
        && start < len
    {
        nals.push(&data[start..len]);
    }
    nals
}

/// Converts an Annex-B sample to 4-byte length-prefixed AVCC/HVCC format, stripping parameter sets
/// (which are stored in `avcC`/`hvcC`) and returning them if encountered.
fn prepare_video_sample(
    codec: VideoCodec,
    raw: &[u8],
    sps_out: &mut Option<Vec<u8>>,
    pps_out: &mut Option<Vec<u8>>,
    vps_out: &mut Option<Vec<u8>>,
) -> Vec<u8> {
    match codec {
        VideoCodec::H264 => {
            let nals = split_annex_b(raw);
            if nals.is_empty() {
                // Already AVCC or raw payload.
                return raw.to_vec();
            }
            let mut out = Vec::with_capacity(raw.len() + 16);
            for nal in nals {
                if nal.is_empty() {
                    continue;
                }
                let nal_type = nal[0] & 0x1F;
                match nal_type {
                    7 => {
                        if sps_out.is_none() {
                            *sps_out = Some(nal.to_vec());
                        }
                    }
                    8 => {
                        if pps_out.is_none() {
                            *pps_out = Some(nal.to_vec());
                        }
                    }
                    9 => {} // AUD
                    _ => {
                        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                        out.extend_from_slice(nal);
                    }
                }
            }
            out
        }
        VideoCodec::Hevc => {
            let nals = split_annex_b(raw);
            if nals.is_empty() {
                return raw.to_vec();
            }
            let mut out = Vec::with_capacity(raw.len() + 16);
            for nal in nals {
                if nal.is_empty() {
                    continue;
                }
                let nal_type = (nal[0] >> 1) & 0x3F;
                match nal_type {
                    32 => {
                        if vps_out.is_none() {
                            *vps_out = Some(nal.to_vec());
                        }
                    }
                    33 => {
                        if sps_out.is_none() {
                            *sps_out = Some(nal.to_vec());
                        }
                    }
                    34 => {
                        if pps_out.is_none() {
                            *pps_out = Some(nal.to_vec());
                        }
                    }
                    35 => {} // AUD
                    _ => {
                        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                        out.extend_from_slice(nal);
                    }
                }
            }
            out
        }
        VideoCodec::Av1 => raw.to_vec(),
    }
}

/// Muxes a `RingSnapshot` into a `faststart` (`ftyp` → `moov` → `mdat`) MP4 byte buffer.
pub fn mux_faststart_mp4(
    snapshot: &RingSnapshot,
    video_cfg: &VideoTrackConfig,
    audio_cfg: Option<&AudioTrackConfig>,
) -> Result<Vec<u8>, MuxError> {
    if snapshot.video.is_empty() {
        return Err(MuxError::EmptyVideoStream);
    }

    let mut sps: Option<Vec<u8>> = None;
    let mut pps: Option<Vec<u8>> = None;
    let mut vps: Option<Vec<u8>> = None;

    let mut mdat_payload = Vec::new();
    let mut video_samples = Vec::with_capacity(snapshot.video.len());

    let mut pts_us = Vec::with_capacity(snapshot.video.len());
    let mut end_us = 0u64;
    for pkt in &snapshot.video {
        let converted =
            prepare_video_sample(video_cfg.codec, &pkt.data, &mut sps, &mut pps, &mut vps);
        if converted.is_empty() {
            continue;
        }
        pts_us.push(pkt.pts_us);
        end_us = end_us.max(packet_end_us(pkt, video_cfg.fps));
        let offset = mdat_payload.len() as u64;
        mdat_payload.extend_from_slice(&converted);
        video_samples.push(PreparedSample {
            size: converted.len() as u32,
            duration_ticks: 0,
            composition_offset: 0,
            is_keyframe: pkt.is_keyframe,
            offset_in_mdat: offset,
        });
    }
    for (sample, (duration, offset)) in video_samples.iter_mut().zip(video_timing(&pts_us, end_us))
    {
        sample.duration_ticks = duration;
        sample.composition_offset = offset;
    }

    if video_samples.is_empty() {
        return Err(MuxError::EmptyVideoStream);
    }

    let codec_box = match video_cfg.codec {
        VideoCodec::H264 => VideoCodecBox::AvcC {
            sps: sps.ok_or(MuxError::MissingCodecHeaders("H.264 SPS"))?,
            pps: pps.ok_or(MuxError::MissingCodecHeaders("H.264 PPS"))?,
        },
        VideoCodec::Hevc => VideoCodecBox::HvcC {
            vps: vps.ok_or(MuxError::MissingCodecHeaders("HEVC VPS"))?,
            sps: sps.ok_or(MuxError::MissingCodecHeaders("HEVC SPS"))?,
            pps: pps.ok_or(MuxError::MissingCodecHeaders("HEVC PPS"))?,
        },
        VideoCodec::Av1 => VideoCodecBox::Av1C {
            config_obus: Vec::new(),
        },
    };

    let mut audio_tracks: Vec<(&AudioTrackConfig, &'static str, Vec<PreparedSample>)> = Vec::new();
    if let Some(acfg) = audio_cfg {
        let has_both = !snapshot.audio_desktop.is_empty() && !snapshot.audio_mic.is_empty();
        if !snapshot.audio_desktop.is_empty() {
            let samples = collect_audio_samples(&snapshot.audio_desktop, &mut mdat_payload, acfg);
            if !samples.is_empty() {
                let label = if has_both {
                    "Rhea Game Audio"
                } else {
                    "Rhea Audio"
                };
                audio_tracks.push((acfg, label, samples));
            }
        }
        if !snapshot.audio_mic.is_empty() {
            let samples = collect_audio_samples(&snapshot.audio_mic, &mut mdat_payload, acfg);
            if !samples.is_empty() {
                audio_tracks.push((acfg, "Rhea Mic", samples));
            }
        }
    }

    let ftyp = build_ftyp(false);

    // Two-pass moov build: co64 uses fixed 8-byte offsets, so moov size is invariant to the actual base offset.
    let probe_moov = build_moov(video_cfg, &codec_box, &video_samples, &audio_tracks, 0);
    let mdat_header_size: u64 = if mdat_payload.len() as u64 + 8 > u32::MAX as u64 {
        16
    } else {
        8
    };
    let mdat_data_offset = (ftyp.len() + probe_moov.len()) as u64 + mdat_header_size;
    let final_moov = build_moov(
        video_cfg,
        &codec_box,
        &video_samples,
        &audio_tracks,
        mdat_data_offset,
    );
    debug_assert_eq!(probe_moov.len(), final_moov.len());

    let total_len = ftyp.len() + final_moov.len() + mdat_header_size as usize + mdat_payload.len();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&final_moov);
    if mdat_header_size == 16 {
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(b"mdat");
        out.extend_from_slice(&(mdat_payload.len() as u64 + 16).to_be_bytes());
    } else {
        out.extend_from_slice(&((mdat_payload.len() + 8) as u32).to_be_bytes());
        out.extend_from_slice(b"mdat");
    }
    out.extend_from_slice(&mdat_payload);

    Ok(out)
}

fn packet_end_us(pkt: &EncodedPacket, fps: u32) -> u64 {
    let duration = if pkt.duration_us > 0 {
        u64::from(pkt.duration_us)
    } else {
        1_000_000 / u64::from(fps.max(1))
    };
    pkt.pts_us.saturating_add(duration)
}

fn audio_duration_ticks(pkt: &EncodedPacket, acfg: &AudioTrackConfig) -> u32 {
    let default_ticks = match acfg.codec {
        AudioCodec::AacLc => 1024,
        AudioCodec::Opus => 960,
    };
    if pkt.duration_us > 0 {
        ((pkt.duration_us as u64 * acfg.sample_rate as u64 + 500_000) / 1_000_000).max(1) as u32
    } else {
        default_ticks
    }
}

fn collect_audio_samples(
    packets: &[EncodedPacket],
    mdat_payload: &mut Vec<u8>,
    acfg: &AudioTrackConfig,
) -> Vec<PreparedSample> {
    let mut out = Vec::with_capacity(packets.len());
    for pkt in packets {
        if pkt.data.is_empty() {
            continue;
        }
        let duration_ticks = audio_duration_ticks(pkt, acfg);
        let offset = mdat_payload.len() as u64;
        mdat_payload.extend_from_slice(&pkt.data);
        out.push(PreparedSample {
            size: pkt.data.len() as u32,
            duration_ticks,
            composition_offset: 0,
            is_keyframe: true,
            offset_in_mdat: offset,
        });
    }
    out
}

struct FragmentSample {
    data: Arc<[u8]>,
    duration_ticks: u32,
    composition_offset: i32,
    is_keyframe: bool,
}

struct PendingVideo {
    data: Arc<[u8]>,
    pts_us: u64,
    end_us: u64,
    is_keyframe: bool,
}

struct FragmentedAudioTrack {
    track_id: u32,
    kind: TrackKind,
    label: &'static str,
    cfg: AudioTrackConfig,
    next_decode_time: u64,
    pending: Vec<EncodedPacket>,
}

/// Crash-safe fragmented MP4 (`fMP4`) streaming writer for direct-to-disk manual recording.
pub struct FragmentedMp4Writer<W: Write> {
    writer: W,
    video_cfg: VideoTrackConfig,
    audio_tracks: Vec<FragmentedAudioTrack>,
    init_written: bool,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    vps: Option<Vec<u8>>,
    seq_number: u32,
    /// Presentation time of the first recorded keyframe; all tracks are written relative to it.
    origin_us: Option<u64>,
    next_decode_time: u64,
    pending: Vec<PendingVideo>,
}

impl<W: Write> FragmentedMp4Writer<W> {
    pub fn new(writer: W, video_cfg: VideoTrackConfig) -> Self {
        Self::with_audio(writer, video_cfg, Vec::new())
    }

    pub fn with_audio(
        writer: W,
        video_cfg: VideoTrackConfig,
        audio_tracks: Vec<(TrackKind, AudioTrackConfig)>,
    ) -> Self {
        let has_both = audio_tracks.len() > 1;
        let tracks = audio_tracks
            .into_iter()
            .enumerate()
            .map(|(idx, (kind, cfg))| {
                let label = match kind {
                    TrackKind::AudioDesktop if has_both => "Rhea Game Audio",
                    TrackKind::AudioDesktop => "Rhea Audio",
                    TrackKind::AudioMic => "Rhea Mic",
                    TrackKind::Video => "Rhea Audio",
                };
                FragmentedAudioTrack {
                    track_id: (2 + idx) as u32,
                    kind,
                    label,
                    cfg,
                    next_decode_time: 0,
                    pending: Vec::new(),
                }
            })
            .collect();
        Self {
            writer,
            video_cfg,
            audio_tracks: tracks,
            init_written: false,
            sps: None,
            pps: None,
            vps: None,
            seq_number: 1,
            origin_us: None,
            next_decode_time: 0,
            pending: Vec::new(),
        }
    }

    pub fn write_video_packet(&mut self, pkt: &EncodedPacket) -> Result<(), MuxError> {
        let converted = prepare_video_sample(
            self.video_cfg.codec,
            &pkt.data,
            &mut self.sps,
            &mut self.pps,
            &mut self.vps,
        );
        if converted.is_empty() {
            return Ok(());
        }

        if self.origin_us.is_none() {
            if !pkt.is_keyframe {
                return Ok(());
            }
            self.origin_us = Some(pkt.pts_us);
        }

        if pkt.is_keyframe && !self.pending.is_empty() {
            self.flush_fragment(Some(pkt.pts_us))?;
        }
        self.pending.push(PendingVideo {
            data: converted.into(),
            pts_us: pkt.pts_us,
            end_us: packet_end_us(pkt, self.video_cfg.fps),
            is_keyframe: pkt.is_keyframe,
        });

        if !self.init_written && self.headers_ready() {
            self.write_init_segment()?;
        }
        Ok(())
    }

    pub fn write_audio_packet(&mut self, pkt: &EncodedPacket) -> Result<(), MuxError> {
        if pkt.data.is_empty() {
            return Ok(());
        }
        let Some(track) = self.audio_tracks.iter_mut().find(|t| t.kind == pkt.track) else {
            return Ok(());
        };
        // Avoid accumulating unbounded audio before the first video IDR arrives.
        if self.origin_us.is_none() && track.pending.len() > 240 {
            track.pending.remove(0);
        }
        track.pending.push(pkt.clone());
        Ok(())
    }

    pub fn finish(mut self) -> Result<W, MuxError> {
        let has_audio = self.audio_tracks.iter().any(|t| !t.pending.is_empty());
        if !self.pending.is_empty() || (self.init_written && has_audio) {
            self.flush_fragment(None)?;
        }
        self.writer.flush()?;
        Ok(self.writer)
    }

    fn headers_ready(&self) -> bool {
        match self.video_cfg.codec {
            VideoCodec::H264 => self.sps.is_some() && self.pps.is_some(),
            VideoCodec::Hevc => self.vps.is_some() && self.sps.is_some() && self.pps.is_some(),
            VideoCodec::Av1 => true,
        }
    }

    fn write_init_segment(&mut self) -> Result<(), MuxError> {
        let codec_box = match self.video_cfg.codec {
            VideoCodec::H264 => VideoCodecBox::AvcC {
                sps: self
                    .sps
                    .clone()
                    .ok_or(MuxError::MissingCodecHeaders("SPS"))?,
                pps: self
                    .pps
                    .clone()
                    .ok_or(MuxError::MissingCodecHeaders("PPS"))?,
            },
            VideoCodec::Hevc => VideoCodecBox::HvcC {
                vps: self
                    .vps
                    .clone()
                    .ok_or(MuxError::MissingCodecHeaders("VPS"))?,
                sps: self
                    .sps
                    .clone()
                    .ok_or(MuxError::MissingCodecHeaders("SPS"))?,
                pps: self
                    .pps
                    .clone()
                    .ok_or(MuxError::MissingCodecHeaders("PPS"))?,
            },
            VideoCodec::Av1 => VideoCodecBox::Av1C {
                config_obus: Vec::new(),
            },
        };
        let ftyp = build_ftyp(true);
        let audio_defs: Vec<(u32, &AudioTrackConfig, &'static str)> = self
            .audio_tracks
            .iter()
            .map(|t| (t.track_id, &t.cfg, t.label))
            .collect();
        let moov = build_fragmented_moov(&self.video_cfg, &codec_box, &audio_defs);
        self.writer.write_all(&ftyp)?;
        self.writer.write_all(&moov)?;
        self.init_written = true;
        Ok(())
    }

    fn flush_fragment(&mut self, next_pts_us: Option<u64>) -> Result<(), MuxError> {
        if !self.init_written {
            if !self.headers_ready() {
                self.pending.clear();
                for t in &mut self.audio_tracks {
                    t.pending.clear();
                }
                return Ok(());
            }
            self.write_init_segment()?;
        }

        let origin_us = self.origin_us.unwrap_or(0);
        let mut mdat_body = Vec::new();
        let mut fragments: Vec<TrackFragment> = Vec::new();

        if !self.pending.is_empty() {
            let pending = std::mem::take(&mut self.pending);
            let pts: Vec<u64> = pending
                .iter()
                .map(|p| p.pts_us.saturating_sub(origin_us))
                .collect();
            let last_end = pending.iter().map(|p| p.end_us).max().unwrap_or(0);
            let end_us = next_pts_us.unwrap_or(last_end).saturating_sub(origin_us);
            let samples = pending
                .into_iter()
                .zip(video_timing(&pts, end_us))
                .map(|(p, (duration_ticks, composition_offset))| FragmentSample {
                    data: p.data,
                    duration_ticks,
                    composition_offset,
                    is_keyframe: p.is_keyframe,
                })
                .collect();
            let first_pts = pts.iter().copied().min().unwrap_or(0);
            fragments.push(TrackFragment::append(
                1,
                us_to_ticks(first_pts, VIDEO_TIMESCALE),
                &mut self.next_decode_time,
                samples,
                &mut mdat_body,
            ));
        }

        for track in &mut self.audio_tracks {
            track.pending.retain(|p| p.pts_us >= origin_us);
            let Some(first) = track.pending.first() else {
                continue;
            };
            let rate = track.cfg.sample_rate;
            let start =
                us_to_ticks(first.pts_us, rate).saturating_sub(us_to_ticks(origin_us, rate));
            let cfg = &track.cfg;
            let samples = track
                .pending
                .drain(..)
                .map(|p| FragmentSample {
                    duration_ticks: audio_duration_ticks(&p, cfg),
                    composition_offset: 0,
                    is_keyframe: true,
                    data: p.data,
                })
                .collect();
            fragments.push(TrackFragment::append(
                track.track_id,
                start,
                &mut track.next_decode_time,
                samples,
                &mut mdat_body,
            ));
        }

        if fragments.is_empty() {
            return Ok(());
        }

        // Two-pass moof build: data_offset is fixed 4-byte i32 per trun, so probe length == final length.
        let moof_probe = build_moof_multi(self.seq_number, &fragments, 0);
        let mdat_base = (moof_probe.len() + 8) as i32;
        let moof = build_moof_multi(self.seq_number, &fragments, mdat_base);
        debug_assert_eq!(moof_probe.len(), moof.len());

        self.writer.write_all(&moof)?;
        self.writer
            .write_all(&((mdat_body.len() + 8) as u32).to_be_bytes())?;
        self.writer.write_all(b"mdat")?;
        self.writer.write_all(&mdat_body)?;
        self.writer.flush()?;

        self.seq_number += 1;
        Ok(())
    }
}

fn mp4_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(8 + payload.len());
    b.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    b.extend_from_slice(fourcc);
    b.extend_from_slice(payload);
    b
}

fn full_box(fourcc: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(4 + payload.len());
    body.push(version);
    body.push(((flags >> 16) & 0xFF) as u8);
    body.push(((flags >> 8) & 0xFF) as u8);
    body.push((flags & 0xFF) as u8);
    body.extend_from_slice(payload);
    mp4_box(fourcc, &body)
}

fn build_ftyp(fragmented: bool) -> Vec<u8> {
    let mut p = Vec::with_capacity(24);
    p.extend_from_slice(b"isom");
    p.extend_from_slice(&0x0000_0200u32.to_be_bytes());
    p.extend_from_slice(b"isom");
    p.extend_from_slice(b"iso2");
    if fragmented {
        p.extend_from_slice(b"iso5");
        p.extend_from_slice(b"mp41");
    } else {
        p.extend_from_slice(b"avc1");
        p.extend_from_slice(b"mp41");
    }
    mp4_box(b"ftyp", &p)
}

fn build_mvhd(timescale: u32, duration: u64, next_track_id: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(108);
    p.extend_from_slice(&0u64.to_be_bytes()); // creation_time
    p.extend_from_slice(&0u64.to_be_bytes()); // modification_time
    p.extend_from_slice(&timescale.to_be_bytes());
    p.extend_from_slice(&duration.to_be_bytes());
    p.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
    p.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    p.extend_from_slice(&[0u8; 10]); // reserved
    // Unity matrix (9 * u32)
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        p.extend_from_slice(&v.to_be_bytes());
    }
    p.extend_from_slice(&[0u8; 24]); // pre_defined
    p.extend_from_slice(&next_track_id.to_be_bytes());
    full_box(b"mvhd", 1, 0, &p)
}

fn build_tkhd(track_id: u32, duration: u64, width: u32, height: u32, is_audio: bool) -> Vec<u8> {
    let mut p = Vec::with_capacity(92);
    p.extend_from_slice(&0u64.to_be_bytes()); // creation
    p.extend_from_slice(&0u64.to_be_bytes()); // modification
    p.extend_from_slice(&track_id.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes()); // reserved
    p.extend_from_slice(&duration.to_be_bytes());
    p.extend_from_slice(&[0u8; 8]); // reserved
    p.extend_from_slice(&0u16.to_be_bytes()); // layer
    p.extend_from_slice(&(if is_audio { 1u16 } else { 0u16 }).to_be_bytes()); // alt group
    p.extend_from_slice(&(if is_audio { 0x0100u16 } else { 0u16 }).to_be_bytes()); // volume
    p.extend_from_slice(&0u16.to_be_bytes()); // reserved
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        p.extend_from_slice(&v.to_be_bytes());
    }
    p.extend_from_slice(&(width << 16).to_be_bytes());
    p.extend_from_slice(&(height << 16).to_be_bytes());
    // flags: track_enabled | track_in_movie
    full_box(b"tkhd", 1, 0x0003, &p)
}

fn build_mdhd(timescale: u32, duration: u64) -> Vec<u8> {
    let mut p = Vec::with_capacity(32);
    p.extend_from_slice(&0u64.to_be_bytes());
    p.extend_from_slice(&0u64.to_be_bytes());
    p.extend_from_slice(&timescale.to_be_bytes());
    p.extend_from_slice(&duration.to_be_bytes());
    p.extend_from_slice(&0x55C4u16.to_be_bytes()); // language 'und'
    p.extend_from_slice(&0u16.to_be_bytes());
    full_box(b"mdhd", 1, 0, &p)
}

fn build_hdlr(handler_type: &[u8; 4], name: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(24 + name.len() + 1);
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(handler_type);
    p.extend_from_slice(&[0u8; 12]);
    p.extend_from_slice(name);
    p.push(0);
    full_box(b"hdlr", 0, 0, &p)
}

fn build_dinf() -> Vec<u8> {
    let url = full_box(b"url ", 0, 0x0001, &[]);
    let mut dref_p = Vec::with_capacity(4 + url.len());
    dref_p.extend_from_slice(&1u32.to_be_bytes());
    dref_p.extend_from_slice(&url);
    let dref = full_box(b"dref", 0, 0, &dref_p);
    mp4_box(b"dinf", &dref)
}

fn build_video_stsd(video_cfg: &VideoTrackConfig, codec_box: &VideoCodecBox) -> Vec<u8> {
    let (fourcc, cfg_box) = match codec_box {
        VideoCodecBox::AvcC { sps, pps } => {
            let profile = sps.get(1).copied().unwrap_or(0x64);
            let compat = sps.get(2).copied().unwrap_or(0x00);
            let level = sps.get(3).copied().unwrap_or(0x2A);
            let mut avcc = Vec::with_capacity(11 + sps.len() + pps.len());
            avcc.push(1); // configurationVersion
            avcc.push(profile);
            avcc.push(compat);
            avcc.push(level);
            avcc.push(0xFF); // 4-byte NALU lengths
            avcc.push(0xE1); // 1 SPS
            avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
            avcc.extend_from_slice(sps);
            avcc.push(1); // 1 PPS
            avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
            avcc.extend_from_slice(pps);
            (*b"avc1", mp4_box(b"avcC", &avcc))
        }
        VideoCodecBox::HvcC { vps, sps, pps } => {
            let mut hvcc = Vec::with_capacity(38 + vps.len() + sps.len() + pps.len());
            hvcc.push(1); // configurationVersion
            hvcc.push(0x01); // Main profile
            hvcc.extend_from_slice(&0x6000_0000u32.to_be_bytes()); // profile_compatibility_flags
            hvcc.extend_from_slice(&[0xB0, 0, 0, 0, 0, 0]); // constraint_indicator_flags
            hvcc.push(120); // level 4.0
            hvcc.extend_from_slice(&0xF000u16.to_be_bytes()); // min_spatial_segmentation_idc
            hvcc.push(0xFC); // parallelismType
            hvcc.push(0xFD); // chromaFormat 4:2:0
            hvcc.push(0xF8); // bitDepthLuma 8
            hvcc.push(0xF8); // bitDepthChroma 8
            hvcc.extend_from_slice(&0u16.to_be_bytes()); // avgFrameRate
            hvcc.push(0x0F); // constantFrameRate=0, numTemporalLayers=1, lengthSizeMinusOne=3
            hvcc.push(3); // 3 NALU arrays (VPS, SPS, PPS)
            for (nal_type, nal) in [(32u8, vps), (33u8, sps), (34u8, pps)] {
                hvcc.push(0x80 | nal_type);
                hvcc.extend_from_slice(&1u16.to_be_bytes());
                hvcc.extend_from_slice(&(nal.len() as u16).to_be_bytes());
                hvcc.extend_from_slice(nal);
            }
            (*b"hvc1", mp4_box(b"hvcC", &hvcc))
        }
        VideoCodecBox::Av1C { config_obus } => {
            let mut av1c = Vec::with_capacity(4 + config_obus.len());
            av1c.push(0x81); // marker=1, version=1
            av1c.push(0x08); // seq_profile=0, seq_level_idx_0=8
            av1c.push(0x0C); // high_bitdepth=0, chroma_subsampling=4:2:0
            av1c.push(0x00);
            av1c.extend_from_slice(config_obus);
            (*b"av01", mp4_box(b"av1C", &av1c))
        }
    };

    let mut entry = Vec::with_capacity(78 + cfg_box.len());
    entry.extend_from_slice(&[0u8; 6]); // reserved
    entry.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    entry.extend_from_slice(&[0u8; 16]); // pre_defined + reserved
    entry.extend_from_slice(&(video_cfg.width as u16).to_be_bytes());
    entry.extend_from_slice(&(video_cfg.height as u16).to_be_bytes());
    entry.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // horiz 72 dpi
    entry.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // vert 72 dpi
    entry.extend_from_slice(&0u32.to_be_bytes()); // reserved
    entry.extend_from_slice(&1u16.to_be_bytes()); // frame_count
    entry.extend_from_slice(&[0u8; 32]); // compressorname
    entry.extend_from_slice(&0x0018u16.to_be_bytes()); // depth 24
    entry.extend_from_slice(&0xFFFFu16.to_be_bytes()); // pre_defined -1
    entry.extend_from_slice(&cfg_box);
    if video_cfg.color == VideoColor::Bt709Limited {
        let mut nclx = Vec::with_capacity(11);
        nclx.extend_from_slice(b"nclx");
        nclx.extend_from_slice(&1u16.to_be_bytes()); // primaries BT.709
        nclx.extend_from_slice(&1u16.to_be_bytes()); // transfer BT.709
        nclx.extend_from_slice(&1u16.to_be_bytes()); // matrix BT.709
        nclx.push(0); // limited range
        entry.extend_from_slice(&mp4_box(b"colr", &nclx));
    }

    let sample_entry = mp4_box(&fourcc, &entry);
    let mut stsd = Vec::with_capacity(4 + sample_entry.len());
    stsd.extend_from_slice(&1u32.to_be_bytes());
    stsd.extend_from_slice(&sample_entry);
    full_box(b"stsd", 0, 0, &stsd)
}

fn build_audio_stsd(acfg: &AudioTrackConfig) -> Vec<u8> {
    let (fourcc, codec_cfg) = match acfg.codec {
        AudioCodec::AacLc => {
            let asc = if acfg.config.is_empty() {
                &[0x11u8, 0x90][..]
            } else {
                acfg.config.as_slice()
            };
            // ESDS descriptor (ISO 14496-1):
            //   ES_DescrTag (0x03): 3 bytes header (ES_ID:2 + flags:1)
            //     + DecoderConfigDescrTag (0x04): 2 bytes tag/len + 13 bytes fixed + DecSpecificInfoTag (2 + asc.len())
            //     + SLConfigDescrTag (0x06): 3 bytes (0x06, 0x01, 0x02)
            let dec_spec_total = 2 + asc.len();
            let dec_cfg_body_len = 13 + dec_spec_total;
            let es_body_len = 3 + (2 + dec_cfg_body_len) + 3;
            let mut esds = Vec::with_capacity(2 + es_body_len);
            esds.push(0x03); // ES_DescrTag
            esds.push(es_body_len as u8);
            esds.extend_from_slice(&1u16.to_be_bytes()); // ES_ID
            esds.push(0x00); // flags
            esds.push(0x04); // DecoderConfigDescrTag
            esds.push(dec_cfg_body_len as u8);
            esds.push(0x40); // MPEG-4 Audio
            esds.push(0x15); // AudioStream
            esds.extend_from_slice(&[0, 0, 0]); // bufferSizeDB
            esds.extend_from_slice(&192_000u32.to_be_bytes()); // maxBitrate
            esds.extend_from_slice(&192_000u32.to_be_bytes()); // avgBitrate
            esds.push(0x05); // DecSpecificInfoTag
            esds.push(asc.len() as u8);
            esds.extend_from_slice(asc);
            esds.push(0x06); // SLConfigDescrTag
            esds.push(0x01);
            esds.push(0x02);
            debug_assert_eq!(esds.len(), 2 + es_body_len);
            (*b"mp4a", full_box(b"esds", 0, 0, &esds))
        }
        AudioCodec::Opus => {
            let mut dops = Vec::with_capacity(11);
            dops.push(0); // Version
            dops.push(acfg.channels as u8);
            dops.extend_from_slice(&312u16.to_be_bytes()); // PreSkip
            dops.extend_from_slice(&acfg.sample_rate.to_be_bytes());
            dops.extend_from_slice(&0i16.to_be_bytes()); // OutputGain
            dops.push(0); // ChannelMappingFamily
            (*b"Opus", mp4_box(b"dOps", &dops))
        }
    };

    let mut entry = Vec::with_capacity(28 + codec_cfg.len());
    entry.extend_from_slice(&[0u8; 6]);
    entry.extend_from_slice(&1u16.to_be_bytes());
    entry.extend_from_slice(&[0u8; 8]);
    entry.extend_from_slice(&acfg.channels.to_be_bytes());
    entry.extend_from_slice(&16u16.to_be_bytes()); // sample size
    entry.extend_from_slice(&0u32.to_be_bytes());
    entry.extend_from_slice(&(acfg.sample_rate << 16).to_be_bytes());
    entry.extend_from_slice(&codec_cfg);

    let sample_entry = mp4_box(&fourcc, &entry);
    let mut stsd = Vec::with_capacity(4 + sample_entry.len());
    stsd.extend_from_slice(&1u32.to_be_bytes());
    stsd.extend_from_slice(&sample_entry);
    full_box(b"stsd", 0, 0, &stsd)
}

fn build_stts(samples: &[PreparedSample]) -> Vec<u8> {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for s in samples {
        if let Some(last) = runs.last_mut()
            && last.1 == s.duration_ticks
        {
            last.0 += 1;
        } else {
            runs.push((1, s.duration_ticks));
        }
    }
    let mut p = Vec::with_capacity(4 + runs.len() * 8);
    p.extend_from_slice(&(runs.len() as u32).to_be_bytes());
    for (count, delta) in runs {
        p.extend_from_slice(&count.to_be_bytes());
        p.extend_from_slice(&delta.to_be_bytes());
    }
    full_box(b"stts", 0, 0, &p)
}

/// Present only for reordered streams; version 1 carries signed offsets.
fn build_ctts(samples: &[PreparedSample]) -> Option<Vec<u8>> {
    if samples.iter().all(|s| s.composition_offset == 0) {
        return None;
    }
    let mut p = Vec::with_capacity(4 + samples.len() * 8);
    p.extend_from_slice(&(samples.len() as u32).to_be_bytes());
    for s in samples {
        p.extend_from_slice(&1u32.to_be_bytes());
        p.extend_from_slice(&s.composition_offset.to_be_bytes());
    }
    Some(full_box(b"ctts", 1, 0, &p))
}

fn build_stss(samples: &[PreparedSample]) -> Vec<u8> {
    let keys: Vec<u32> = samples
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_keyframe)
        .map(|(i, _)| (i + 1) as u32)
        .collect();
    let mut p = Vec::with_capacity(4 + keys.len() * 4);
    p.extend_from_slice(&(keys.len() as u32).to_be_bytes());
    for k in keys {
        p.extend_from_slice(&k.to_be_bytes());
    }
    full_box(b"stss", 0, 0, &p)
}

fn build_stsc_one_per_chunk() -> Vec<u8> {
    let mut p = Vec::with_capacity(16);
    p.extend_from_slice(&1u32.to_be_bytes()); // entry_count
    p.extend_from_slice(&1u32.to_be_bytes()); // first_chunk
    p.extend_from_slice(&1u32.to_be_bytes()); // samples_per_chunk
    p.extend_from_slice(&1u32.to_be_bytes()); // sample_description_index
    full_box(b"stsc", 0, 0, &p)
}

fn build_stsz(samples: &[PreparedSample]) -> Vec<u8> {
    let mut p = Vec::with_capacity(8 + samples.len() * 4);
    p.extend_from_slice(&0u32.to_be_bytes()); // variable sizes
    p.extend_from_slice(&(samples.len() as u32).to_be_bytes());
    for s in samples {
        p.extend_from_slice(&s.size.to_be_bytes());
    }
    full_box(b"stsz", 0, 0, &p)
}

fn build_co64(samples: &[PreparedSample], mdat_data_offset: u64) -> Vec<u8> {
    let mut p = Vec::with_capacity(4 + samples.len() * 8);
    p.extend_from_slice(&(samples.len() as u32).to_be_bytes());
    for s in samples {
        p.extend_from_slice(&(mdat_data_offset + s.offset_in_mdat).to_be_bytes());
    }
    full_box(b"co64", 0, 0, &p)
}

fn build_moov(
    video_cfg: &VideoTrackConfig,
    codec_box: &VideoCodecBox,
    video_samples: &[PreparedSample],
    audio_tracks: &[(&AudioTrackConfig, &'static str, Vec<PreparedSample>)],
    mdat_data_offset: u64,
) -> Vec<u8> {
    let video_dur: u64 = video_samples.iter().map(|s| s.duration_ticks as u64).sum();
    let next_track_id = (2 + audio_tracks.len()) as u32;

    let mut moov_body = Vec::new();
    moov_body.extend_from_slice(&build_mvhd(VIDEO_TIMESCALE, video_dur, next_track_id));

    // Video track (track_id = 1)
    let mut v_stbl = Vec::new();
    v_stbl.extend_from_slice(&build_video_stsd(video_cfg, codec_box));
    v_stbl.extend_from_slice(&build_stts(video_samples));
    if let Some(ctts) = build_ctts(video_samples) {
        v_stbl.extend_from_slice(&ctts);
    }
    v_stbl.extend_from_slice(&build_stss(video_samples));
    v_stbl.extend_from_slice(&build_stsc_one_per_chunk());
    v_stbl.extend_from_slice(&build_stsz(video_samples));
    v_stbl.extend_from_slice(&build_co64(video_samples, mdat_data_offset));

    let mut v_minf = Vec::new();
    v_minf.extend_from_slice(&full_box(b"vmhd", 0, 1, &[0u8; 8]));
    v_minf.extend_from_slice(&build_dinf());
    v_minf.extend_from_slice(&mp4_box(b"stbl", &v_stbl));

    let mut v_mdia = Vec::new();
    v_mdia.extend_from_slice(&build_mdhd(VIDEO_TIMESCALE, video_dur));
    v_mdia.extend_from_slice(&build_hdlr(b"vide", b"Rhea Video"));
    v_mdia.extend_from_slice(&mp4_box(b"minf", &v_minf));

    let mut v_trak = Vec::new();
    v_trak.extend_from_slice(&build_tkhd(
        1,
        video_dur,
        video_cfg.width,
        video_cfg.height,
        false,
    ));
    v_trak.extend_from_slice(&mp4_box(b"mdia", &v_mdia));
    moov_body.extend_from_slice(&mp4_box(b"trak", &v_trak));

    // Audio tracks (track_id = 2, 3, ...)
    for (idx, (acfg, label, samples)) in audio_tracks.iter().enumerate() {
        let track_id = (2 + idx) as u32;
        let audio_dur: u64 = samples.iter().map(|s| s.duration_ticks as u64).sum();
        let mvhd_dur = (audio_dur * VIDEO_TIMESCALE as u64) / acfg.sample_rate.max(1) as u64;

        let mut a_stbl = Vec::new();
        a_stbl.extend_from_slice(&build_audio_stsd(acfg));
        a_stbl.extend_from_slice(&build_stts(samples));
        a_stbl.extend_from_slice(&build_stsc_one_per_chunk());
        a_stbl.extend_from_slice(&build_stsz(samples));
        a_stbl.extend_from_slice(&build_co64(samples, mdat_data_offset));

        let mut a_minf = Vec::new();
        a_minf.extend_from_slice(&full_box(b"smhd", 0, 0, &[0u8; 4]));
        a_minf.extend_from_slice(&build_dinf());
        a_minf.extend_from_slice(&mp4_box(b"stbl", &a_stbl));

        let mut a_mdia = Vec::new();
        a_mdia.extend_from_slice(&build_mdhd(
            acfg.sample_rate.max(AUDIO_TIMESCALE),
            audio_dur,
        ));
        a_mdia.extend_from_slice(&build_hdlr(b"soun", label.as_bytes()));
        a_mdia.extend_from_slice(&mp4_box(b"minf", &a_minf));

        let mut a_trak = Vec::new();
        a_trak.extend_from_slice(&build_tkhd(track_id, mvhd_dur, 0, 0, true));
        a_trak.extend_from_slice(&mp4_box(b"mdia", &a_mdia));
        moov_body.extend_from_slice(&mp4_box(b"trak", &a_trak));
    }

    mp4_box(b"moov", &moov_body)
}

fn build_fragmented_moov(
    video_cfg: &VideoTrackConfig,
    codec_box: &VideoCodecBox,
    audio_tracks: &[(u32, &AudioTrackConfig, &'static str)],
) -> Vec<u8> {
    let next_track_id = (2 + audio_tracks.len()) as u32;
    let mut moov_body = Vec::new();
    moov_body.extend_from_slice(&build_mvhd(VIDEO_TIMESCALE, 0, next_track_id));

    let empty = full_box(b"stts", 0, 0, &0u32.to_be_bytes());
    let empty_stsc = full_box(b"stsc", 0, 0, &0u32.to_be_bytes());
    let empty_stsz = full_box(b"stsz", 0, 0, &[0u8; 8]);
    let empty_stco = full_box(b"stco", 0, 0, &0u32.to_be_bytes());

    let mut v_stbl = Vec::new();
    v_stbl.extend_from_slice(&build_video_stsd(video_cfg, codec_box));
    v_stbl.extend_from_slice(&empty);
    v_stbl.extend_from_slice(&empty_stsc);
    v_stbl.extend_from_slice(&empty_stsz);
    v_stbl.extend_from_slice(&empty_stco);

    let mut v_minf = Vec::new();
    v_minf.extend_from_slice(&full_box(b"vmhd", 0, 1, &[0u8; 8]));
    v_minf.extend_from_slice(&build_dinf());
    v_minf.extend_from_slice(&mp4_box(b"stbl", &v_stbl));

    let mut v_mdia = Vec::new();
    v_mdia.extend_from_slice(&build_mdhd(VIDEO_TIMESCALE, 0));
    v_mdia.extend_from_slice(&build_hdlr(b"vide", b"Rhea Video"));
    v_mdia.extend_from_slice(&mp4_box(b"minf", &v_minf));

    let mut v_trak = Vec::new();
    v_trak.extend_from_slice(&build_tkhd(1, 0, video_cfg.width, video_cfg.height, false));
    v_trak.extend_from_slice(&mp4_box(b"mdia", &v_mdia));
    moov_body.extend_from_slice(&mp4_box(b"trak", &v_trak));

    // Audio track definitions in fragmented moov.
    for &(track_id, acfg, label) in audio_tracks {
        let mut a_stbl = Vec::new();
        a_stbl.extend_from_slice(&build_audio_stsd(acfg));
        a_stbl.extend_from_slice(&empty);
        a_stbl.extend_from_slice(&empty_stsc);
        a_stbl.extend_from_slice(&empty_stsz);
        a_stbl.extend_from_slice(&empty_stco);

        let mut a_minf = Vec::new();
        a_minf.extend_from_slice(&full_box(b"smhd", 0, 0, &[0u8; 4]));
        a_minf.extend_from_slice(&build_dinf());
        a_minf.extend_from_slice(&mp4_box(b"stbl", &a_stbl));

        let mut a_mdia = Vec::new();
        a_mdia.extend_from_slice(&build_mdhd(acfg.sample_rate.max(AUDIO_TIMESCALE), 0));
        a_mdia.extend_from_slice(&build_hdlr(b"soun", label.as_bytes()));
        a_mdia.extend_from_slice(&mp4_box(b"minf", &a_minf));

        let mut a_trak = Vec::new();
        a_trak.extend_from_slice(&build_tkhd(track_id, 0, 0, 0, true));
        a_trak.extend_from_slice(&mp4_box(b"mdia", &a_mdia));
        moov_body.extend_from_slice(&mp4_box(b"trak", &a_trak));
    }

    // mvex -> trex per track
    let mut mvex_body = Vec::new();
    let mut v_trex = Vec::with_capacity(20);
    v_trex.extend_from_slice(&1u32.to_be_bytes()); // track_ID
    v_trex.extend_from_slice(&1u32.to_be_bytes()); // default_sample_description_index
    v_trex.extend_from_slice(&(VIDEO_TIMESCALE / video_cfg.fps.max(1)).to_be_bytes());
    v_trex.extend_from_slice(&0u32.to_be_bytes());
    v_trex.extend_from_slice(&0u32.to_be_bytes());
    mvex_body.extend_from_slice(&full_box(b"trex", 0, 0, &v_trex));

    for &(track_id, acfg, _) in audio_tracks {
        let default_dur: u32 = match acfg.codec {
            AudioCodec::AacLc => 1024,
            AudioCodec::Opus => 960,
        };
        let mut a_trex = Vec::with_capacity(20);
        a_trex.extend_from_slice(&track_id.to_be_bytes());
        a_trex.extend_from_slice(&1u32.to_be_bytes());
        a_trex.extend_from_slice(&default_dur.to_be_bytes());
        a_trex.extend_from_slice(&0u32.to_be_bytes());
        a_trex.extend_from_slice(&0x0200_0000u32.to_be_bytes()); // sync sample
        mvex_body.extend_from_slice(&full_box(b"trex", 0, 0, &a_trex));
    }

    let mvex = mp4_box(b"mvex", &mvex_body);
    moov_body.extend_from_slice(&mvex);

    mp4_box(b"moov", &moov_body)
}

struct TrackFragment {
    track_id: u32,
    base_decode_time: u64,
    samples: Vec<FragmentSample>,
    rel_mdat_offset: usize,
}

impl TrackFragment {
    /// Appends sample data to `mdat` and anchors the fragment at its real start time.
    fn append(
        track_id: u32,
        start: u64,
        next_decode_time: &mut u64,
        samples: Vec<FragmentSample>,
        mdat: &mut Vec<u8>,
    ) -> Self {
        let rel_mdat_offset = mdat.len();
        let base_decode_time = start.max(*next_decode_time);
        let mut total = 0u64;
        for s in &samples {
            mdat.extend_from_slice(&s.data);
            total += u64::from(s.duration_ticks);
        }
        *next_decode_time = base_decode_time + total;
        Self {
            track_id,
            base_decode_time,
            samples,
            rel_mdat_offset,
        }
    }
}

fn build_moof_multi(
    seq_number: u32,
    fragments: &[TrackFragment],
    mdat_base_offset: i32,
) -> Vec<u8> {
    let mfhd = full_box(b"mfhd", 0, 0, &seq_number.to_be_bytes());
    let mut moof_p = Vec::new();
    moof_p.extend_from_slice(&mfhd);

    for spec in fragments {
        // tfhd: default-base-is-moof (0x020000)
        let tfhd = full_box(b"tfhd", 0, 0x02_0000, &spec.track_id.to_be_bytes());
        let tfdt = full_box(b"tfdt", 1, 0, &spec.base_decode_time.to_be_bytes());
        let data_offset = mdat_base_offset + spec.rel_mdat_offset as i32;

        // trun flags: data-offset-present (0x01) | sample-duration (0x100) | sample-size (0x200)
        // | sample-flags (0x400) | signed composition offset (0x800, version 1)
        let reordered = spec.samples.iter().any(|s| s.composition_offset != 0);
        let mut trun_p = Vec::with_capacity(8 + spec.samples.len() * 16);
        trun_p.extend_from_slice(&(spec.samples.len() as u32).to_be_bytes());
        trun_p.extend_from_slice(&data_offset.to_be_bytes());
        for sample in &spec.samples {
            trun_p.extend_from_slice(&sample.duration_ticks.to_be_bytes());
            trun_p.extend_from_slice(&(sample.data.len() as u32).to_be_bytes());
            let flags: u32 = if sample.is_keyframe {
                0x0200_0000
            } else {
                0x0101_0000
            };
            trun_p.extend_from_slice(&flags.to_be_bytes());
            if reordered {
                trun_p.extend_from_slice(&sample.composition_offset.to_be_bytes());
            }
        }
        let trun = if reordered {
            full_box(b"trun", 1, 0x00_0F01, &trun_p)
        } else {
            full_box(b"trun", 0, 0x00_0701, &trun_p)
        };

        let mut traf_p = Vec::new();
        traf_p.extend_from_slice(&tfhd);
        traf_p.extend_from_slice(&tfdt);
        traf_p.extend_from_slice(&trun);
        moof_p.extend_from_slice(&mp4_box(b"traf", &traf_p));
    }

    mp4_box(b"moof", &moof_p)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal valid H.264 Baseline 16x16 SPS + PPS + I-PCM IDR slice (decodable by FFmpeg/browsers).
    fn sample_h264_idr_16x16() -> Vec<u8> {
        // SPS (16x16 Baseline Profile 66, level 3.0)
        let sps: &[u8] = &[
            0x67, 0x42, 0xC0, 0x1E, 0xDA, 0x0F, 0x0A, 0x69, 0xA8, 0x08, 0x08, 0x08, 0x10,
        ];
        // PPS
        let pps: &[u8] = &[0x68, 0xCE, 0x3C, 0x80];
        // IDR slice header + minimal payload
        let idr: &[u8] = &[0x65, 0x88, 0x84, 0x00, 0x33, 0xFF];
        let mut out = Vec::new();
        for nal in [sps, pps, idr] {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(nal);
        }
        out
    }

    #[test]
    fn faststart_places_moov_before_mdat() {
        let idr = sample_h264_idr_16x16();
        let snap = RingSnapshot {
            video: vec![
                EncodedPacket {
                    track: TrackKind::Video,
                    pts_us: 0,
                    dts_us: 0,
                    duration_us: 16_667,
                    is_keyframe: true,
                    data: idr.clone().into(),
                },
                EncodedPacket {
                    track: TrackKind::Video,
                    pts_us: 16_667,
                    dts_us: 16_667,
                    duration_us: 16_667,
                    is_keyframe: false,
                    data: vec![0, 0, 0, 1, 0x41, 0x9A, 0x22, 0x33].into(),
                },
            ],
            audio_desktop: vec![EncodedPacket {
                track: TrackKind::AudioDesktop,
                pts_us: 0,
                dts_us: 0,
                duration_us: 21_333,
                is_keyframe: true,
                data: vec![0xDE, 0x04, 0x00, 0x26].into(),
            }],
            audio_mic: vec![],
            duration_us: 33_334,
        };

        let bytes = mux_faststart_mp4(
            &snap,
            &VideoTrackConfig {
                codec: VideoCodec::H264,
                width: 16,
                height: 16,
                fps: 60,
                color: VideoColor::Unspecified,
            },
            Some(&AudioTrackConfig::default()),
        )
        .expect("mux should succeed");

        // Verify top-level box order: ftyp -> moov -> mdat
        let mut pos = 0usize;
        let mut boxes = Vec::new();
        while pos + 8 <= bytes.len() {
            let sz = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
            let tag = std::str::from_utf8(&bytes[pos + 4..pos + 8]).unwrap();
            boxes.push(tag.to_string());
            assert!(sz >= 8 && pos + sz <= bytes.len());
            pos += sz;
        }
        assert_eq!(boxes, vec!["ftyp", "moov", "mdat"]);
        assert_eq!(pos, bytes.len());
    }

    #[test]
    fn video_stsd_writes_colr_only_when_color_is_known() {
        let codec_box = VideoCodecBox::AvcC {
            sps: vec![0x67, 0x64, 0x00, 0x2A],
            pps: vec![0x68, 0xEE],
        };
        let mut cfg = VideoTrackConfig {
            codec: VideoCodec::H264,
            width: 16,
            height: 16,
            fps: 60,
            color: VideoColor::Unspecified,
        };
        let plain = build_video_stsd(&cfg, &codec_box);
        assert!(!plain.windows(4).any(|w| w == b"colr"));

        cfg.color = VideoColor::Bt709Limited;
        let tagged = build_video_stsd(&cfg, &codec_box);
        let at = tagged.windows(4).position(|w| w == b"colr").unwrap();
        assert_eq!(
            u32::from_be_bytes(tagged[at - 4..at].try_into().unwrap()),
            19
        );
        assert_eq!(&tagged[at + 4..at + 15], b"nclx\0\x01\0\x01\0\x01\0");
        assert_eq!(tagged.len(), plain.len() + 19);
    }

    #[test]
    fn aac_esds_descriptor_lengths_match_exact_payload() {
        let stsd = build_audio_stsd(&AudioTrackConfig::default());
        let esds_pos = stsd
            .windows(4)
            .position(|w| w == b"esds")
            .expect("esds box present");
        let box_start = esds_pos - 4;
        let box_len =
            u32::from_be_bytes(stsd[box_start..box_start + 4].try_into().unwrap()) as usize;
        // FullBox header = 12 bytes (size:4, fourcc:4, version+flags:4)
        let desc = &stsd[box_start + 12..box_start + box_len];
        assert_eq!(desc[0], 0x03); // ES_DescrTag
        assert_eq!(desc[1] as usize + 2, desc.len());
        assert_eq!(desc[5], 0x04); // DecoderConfigDescrTag
        let dec_cfg_len = desc[6] as usize;
        // After 0x04 (2 bytes) + dec_cfg_len bytes comes SLConfigDescrTag (0x06, 0x01, 0x02)
        assert_eq!(5 + 2 + dec_cfg_len + 3, desc.len());
        assert_eq!(&desc[desc.len() - 3..], &[0x06, 0x01, 0x02]);
    }

    #[test]
    fn audio_duration_rounds_to_1024_ticks_at_48khz() {
        let cfg = AudioTrackConfig::default();
        let pkt = EncodedPacket {
            track: TrackKind::AudioDesktop,
            pts_us: 0,
            dts_us: 0,
            duration_us: 21_333,
            is_keyframe: true,
            data: vec![0xDE, 0x04].into(),
        };
        assert_eq!(audio_duration_ticks(&pkt, &cfg), 1024);
    }

    #[test]
    fn fragmented_writer_emits_moof_and_mdat() {
        let idr = sample_h264_idr_16x16();
        let mut buf = Vec::new();
        let mut writer = FragmentedMp4Writer::new(
            &mut buf,
            VideoTrackConfig {
                codec: VideoCodec::H264,
                width: 16,
                height: 16,
                fps: 60,
                color: VideoColor::Unspecified,
            },
        );
        writer
            .write_video_packet(&EncodedPacket {
                track: TrackKind::Video,
                pts_us: 0,
                dts_us: 0,
                duration_us: 16_667,
                is_keyframe: true,
                data: idr.into(),
            })
            .unwrap();
        writer.finish().unwrap();

        let mut pos = 0usize;
        let mut boxes = Vec::new();
        while pos + 8 <= buf.len() {
            let sz = u32::from_be_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
            let tag = std::str::from_utf8(&buf[pos + 4..pos + 8]).unwrap();
            boxes.push(tag.to_string());
            pos += sz;
        }
        assert_eq!(boxes, vec!["ftyp", "moov", "moof", "mdat"]);
    }

    #[test]
    fn fragmented_writer_supports_dual_audio_tracks() {
        let idr = sample_h264_idr_16x16();
        let mut buf = Vec::new();
        let mut writer = FragmentedMp4Writer::with_audio(
            &mut buf,
            VideoTrackConfig {
                codec: VideoCodec::H264,
                width: 16,
                height: 16,
                fps: 60,
                color: VideoColor::Unspecified,
            },
            vec![
                (TrackKind::AudioDesktop, AudioTrackConfig::default()),
                (TrackKind::AudioMic, AudioTrackConfig::default()),
            ],
        );
        writer
            .write_video_packet(&EncodedPacket {
                track: TrackKind::Video,
                pts_us: 0,
                dts_us: 0,
                duration_us: 16_667,
                is_keyframe: true,
                data: idr.into(),
            })
            .unwrap();
        writer
            .write_audio_packet(&EncodedPacket {
                track: TrackKind::AudioDesktop,
                pts_us: 0,
                dts_us: 0,
                duration_us: 21_333,
                is_keyframe: true,
                data: vec![0xDE, 0x04, 0x00, 0x26].into(),
            })
            .unwrap();
        writer
            .write_audio_packet(&EncodedPacket {
                track: TrackKind::AudioMic,
                pts_us: 0,
                dts_us: 0,
                duration_us: 21_333,
                is_keyframe: true,
                data: vec![0xDE, 0x04, 0x00, 0x27].into(),
            })
            .unwrap();
        writer.finish().unwrap();

        let mut pos = 0usize;
        let mut boxes = Vec::new();
        let mut moof_slice: &[u8] = &[];
        while pos + 8 <= buf.len() {
            let sz = u32::from_be_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
            let tag = std::str::from_utf8(&buf[pos + 4..pos + 8]).unwrap();
            if tag == "moof" {
                moof_slice = &buf[pos..pos + sz];
            }
            boxes.push(tag.to_string());
            pos += sz;
        }
        assert_eq!(boxes, vec!["ftyp", "moov", "moof", "mdat"]);
        // Expect 3 traf boxes inside moof (video + desktop audio + mic audio).
        let traf_count = moof_slice.windows(4).filter(|w| w == b"traf").count();
        assert_eq!(traf_count, 3);
    }

    fn frame(pts_us: u64, key: bool) -> EncodedPacket {
        EncodedPacket {
            track: TrackKind::Video,
            pts_us,
            dts_us: pts_us,
            duration_us: 16_667,
            is_keyframe: key,
            data: if key {
                sample_h264_idr_16x16().into()
            } else {
                vec![0, 0, 0, 1, 0x41, 0x9A, 0x22, 0x33].into()
            },
        }
    }

    fn aac(pts_us: u64) -> EncodedPacket {
        EncodedPacket {
            track: TrackKind::AudioDesktop,
            pts_us,
            dts_us: pts_us,
            duration_us: 21_333,
            is_keyframe: true,
            data: vec![0xDE, 0x04, 0x00, 0x26].into(),
        }
    }

    fn h264_16x16() -> VideoTrackConfig {
        VideoTrackConfig {
            codec: VideoCodec::H264,
            width: 16,
            height: 16,
            fps: 60,
            color: VideoColor::Unspecified,
        }
    }

    fn box_payloads<'a>(bytes: &'a [u8], fourcc: &[u8; 4]) -> Vec<&'a [u8]> {
        bytes
            .windows(4)
            .enumerate()
            .filter(|(_, w)| w == fourcc)
            .map(|(at, _)| {
                let len = u32::from_be_bytes(bytes[at - 4..at].try_into().unwrap()) as usize;
                &bytes[at + 4..at - 4 + len]
            })
            .collect()
    }

    fn be32(b: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn steady_60fps_timestamps_give_constant_durations() {
        let pts: Vec<u64> = (0..600u64)
            .map(|i| i * 16_666_666 / 1_000_000)
            .map(|ms| ms * 1000)
            .collect();
        assert!(video_timing(&pts, 10_000_000).iter().all(|t| t.1 == 0));
        let pts: Vec<u64> = (0..600u64).map(|i| i * 16_666_666 / 1_000).collect();
        let timing = video_timing(&pts, 10_000_000);
        assert!(timing.iter().all(|&(d, _)| (1_499..=1_501).contains(&d)));
    }

    #[test]
    fn reordered_frames_keep_their_presentation_times() {
        let pts = [0u64, 50_000, 16_667, 33_333, 66_667];
        let timing = video_timing(&pts, 83_333);
        let mut dts = 0i64;
        for (i, (duration, offset)) in timing.iter().enumerate() {
            assert_eq!(dts + i64::from(*offset), us_to_ticks(pts[i], 90_000) as i64);
            dts += i64::from(*duration);
        }
        assert_eq!(dts, 7_500);
    }

    #[test]
    fn recording_keeps_real_time_across_a_dropped_frame_gap() {
        let mut buf = Vec::new();
        let mut writer = FragmentedMp4Writer::with_audio(
            &mut buf,
            h264_16x16(),
            vec![(TrackKind::AudioDesktop, AudioTrackConfig::default())],
        );
        let origin = 500_000u64;
        writer.write_audio_packet(&aac(origin - 21_333)).unwrap();
        writer
            .write_video_packet(&frame(origin - 16_667, false))
            .unwrap();
        for pts in [0, 16_667, 100_000] {
            writer
                .write_video_packet(&frame(origin + pts, pts == 0))
                .unwrap();
        }
        writer.write_audio_packet(&aac(origin + 10_000)).unwrap();
        writer
            .write_video_packet(&frame(origin + 116_667, true))
            .unwrap();
        writer.finish().unwrap();

        let truns = box_payloads(&buf, b"trun");
        assert_eq!(be32(truns[0], 4), 3);
        let durations: Vec<u32> = (0..3).map(|i| be32(truns[0], 12 + i * 12)).collect();
        assert_eq!(durations, vec![1_500, 7_500, 1_500]);

        let tfdts: Vec<u32> = box_payloads(&buf, b"tfdt")
            .iter()
            .map(|b| be32(b, 8))
            .collect();
        assert_eq!(tfdts, vec![0, 480, 10_500]);
    }
}
