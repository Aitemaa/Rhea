//! Pure-Rust ISO BMFF (`.mp4`) muxer for faststart instant replays and crash-safe fragmented recordings.

use std::fmt;
use std::io::{self, Write};

use karec_core::{EncodedPacket, RingSnapshot, VideoCodec};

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

#[derive(Debug, Clone)]
pub struct VideoTrackConfig {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

struct PreparedSample {
    data: Vec<u8>,
    duration_ticks: u32,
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

    let default_frame_ticks = VIDEO_TIMESCALE / video_cfg.fps.max(1);
    for (idx, pkt) in snapshot.video.iter().enumerate() {
        let converted =
            prepare_video_sample(video_cfg.codec, &pkt.data, &mut sps, &mut pps, &mut vps);
        if converted.is_empty() {
            continue;
        }
        let duration_ticks = if idx + 1 < snapshot.video.len() {
            let delta_us = snapshot.video[idx + 1].pts_us.saturating_sub(pkt.pts_us);
            if delta_us > 0 {
                ((delta_us * VIDEO_TIMESCALE as u64) / 1_000_000).max(1) as u32
            } else {
                default_frame_ticks
            }
        } else if pkt.duration_us > 0 {
            ((pkt.duration_us as u64 * VIDEO_TIMESCALE as u64) / 1_000_000).max(1) as u32
        } else {
            default_frame_ticks
        };

        let offset = mdat_payload.len() as u64;
        mdat_payload.extend_from_slice(&converted);
        video_samples.push(PreparedSample {
            data: converted,
            duration_ticks,
            is_keyframe: pkt.is_keyframe,
            offset_in_mdat: offset,
        });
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

    let mut audio_tracks: Vec<(&AudioTrackConfig, Vec<PreparedSample>)> = Vec::new();
    if let Some(acfg) = audio_cfg {
        if !snapshot.audio_desktop.is_empty() {
            let samples = collect_audio_samples(&snapshot.audio_desktop, &mut mdat_payload, acfg);
            if !samples.is_empty() {
                audio_tracks.push((acfg, samples));
            }
        }
        if !snapshot.audio_mic.is_empty() {
            let samples = collect_audio_samples(&snapshot.audio_mic, &mut mdat_payload, acfg);
            if !samples.is_empty() {
                audio_tracks.push((acfg, samples));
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

fn collect_audio_samples(
    packets: &[EncodedPacket],
    mdat_payload: &mut Vec<u8>,
    acfg: &AudioTrackConfig,
) -> Vec<PreparedSample> {
    let default_ticks = match acfg.codec {
        AudioCodec::AacLc => 1024,
        AudioCodec::Opus => 960,
    };
    let mut out = Vec::with_capacity(packets.len());
    for pkt in packets {
        if pkt.data.is_empty() {
            continue;
        }
        let duration_ticks = if pkt.duration_us > 0 {
            ((pkt.duration_us as u64 * acfg.sample_rate as u64) / 1_000_000).max(1) as u32
        } else {
            default_ticks
        };
        let offset = mdat_payload.len() as u64;
        mdat_payload.extend_from_slice(&pkt.data);
        out.push(PreparedSample {
            data: pkt.data.clone(),
            duration_ticks,
            is_keyframe: true,
            offset_in_mdat: offset,
        });
    }
    out
}

/// Crash-safe fragmented MP4 (`fMP4`) streaming writer for direct-to-disk manual recording.
pub struct FragmentedMp4Writer<W: Write> {
    writer: W,
    video_cfg: VideoTrackConfig,
    init_written: bool,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    vps: Option<Vec<u8>>,
    seq_number: u32,
    base_decode_time: u64,
    pending_samples: Vec<(Vec<u8>, u32, bool)>,
}

impl<W: Write> FragmentedMp4Writer<W> {
    pub fn new(writer: W, video_cfg: VideoTrackConfig) -> Self {
        Self {
            writer,
            video_cfg,
            init_written: false,
            sps: None,
            pps: None,
            vps: None,
            seq_number: 1,
            base_decode_time: 0,
            pending_samples: Vec::new(),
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

        if pkt.is_keyframe && !self.pending_samples.is_empty() {
            self.flush_fragment()?;
        }

        let ticks = if pkt.duration_us > 0 {
            ((pkt.duration_us as u64 * VIDEO_TIMESCALE as u64) / 1_000_000).max(1) as u32
        } else {
            VIDEO_TIMESCALE / self.video_cfg.fps.max(1)
        };
        self.pending_samples
            .push((converted, ticks, pkt.is_keyframe));

        if !self.init_written && self.headers_ready() {
            self.write_init_segment()?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<W, MuxError> {
        if !self.pending_samples.is_empty() {
            self.flush_fragment()?;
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
        let moov = build_fragmented_moov(&self.video_cfg, &codec_box);
        self.writer.write_all(&ftyp)?;
        self.writer.write_all(&moov)?;
        self.init_written = true;
        Ok(())
    }

    fn flush_fragment(&mut self) -> Result<(), MuxError> {
        if !self.init_written {
            if !self.headers_ready() {
                self.pending_samples.clear();
                return Ok(());
            }
            self.write_init_segment()?;
        }
        if self.pending_samples.is_empty() {
            return Ok(());
        }

        let mut mdat_body = Vec::new();
        for (data, _, _) in &self.pending_samples {
            mdat_body.extend_from_slice(data);
        }

        // Build moof with data_offset pointing into the immediately following mdat payload.
        let moof_probe = build_moof(
            self.seq_number,
            self.base_decode_time,
            &self.pending_samples,
            0,
        );
        let data_offset = (moof_probe.len() + 8) as i32;
        let moof = build_moof(
            self.seq_number,
            self.base_decode_time,
            &self.pending_samples,
            data_offset,
        );
        self.writer.write_all(&moof)?;
        self.writer
            .write_all(&((mdat_body.len() + 8) as u32).to_be_bytes())?;
        self.writer.write_all(b"mdat")?;
        self.writer.write_all(&mdat_body)?;
        self.writer.flush()?;

        for (_, dur, _) in &self.pending_samples {
            self.base_decode_time = self.base_decode_time.saturating_add(*dur as u64);
        }
        self.seq_number += 1;
        self.pending_samples.clear();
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
            // ESDS descriptor
            let dec_spec_len = 2 + asc.len();
            let dec_cfg_len = 15 + dec_spec_len;
            let es_len = 5 + dec_cfg_len + 3;
            let mut esds = Vec::with_capacity(es_len + 2);
            esds.push(0x03); // ES_DescrTag
            esds.push(es_len as u8);
            esds.extend_from_slice(&1u16.to_be_bytes()); // ES_ID
            esds.push(0x00); // flags
            esds.push(0x04); // DecoderConfigDescrTag
            esds.push(dec_cfg_len as u8);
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
        p.extend_from_slice(&(s.data.len() as u32).to_be_bytes());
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
    audio_tracks: &[(&AudioTrackConfig, Vec<PreparedSample>)],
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
    v_mdia.extend_from_slice(&build_hdlr(b"vide", b"Karec Video"));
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
    for (idx, (acfg, samples)) in audio_tracks.iter().enumerate() {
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
        a_mdia.extend_from_slice(&build_hdlr(
            b"soun",
            if idx == 0 {
                b"Karec Game Audio"
            } else {
                b"Karec Mic"
            },
        ));
        a_mdia.extend_from_slice(&mp4_box(b"minf", &a_minf));

        let mut a_trak = Vec::new();
        a_trak.extend_from_slice(&build_tkhd(track_id, mvhd_dur, 0, 0, true));
        a_trak.extend_from_slice(&mp4_box(b"mdia", &a_mdia));
        moov_body.extend_from_slice(&mp4_box(b"trak", &a_trak));
    }

    mp4_box(b"moov", &moov_body)
}

fn build_fragmented_moov(video_cfg: &VideoTrackConfig, codec_box: &VideoCodecBox) -> Vec<u8> {
    let mut moov_body = Vec::new();
    moov_body.extend_from_slice(&build_mvhd(VIDEO_TIMESCALE, 0, 2));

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
    v_mdia.extend_from_slice(&build_hdlr(b"vide", b"Karec Video"));
    v_mdia.extend_from_slice(&mp4_box(b"minf", &v_minf));

    let mut v_trak = Vec::new();
    v_trak.extend_from_slice(&build_tkhd(1, 0, video_cfg.width, video_cfg.height, false));
    v_trak.extend_from_slice(&mp4_box(b"mdia", &v_mdia));
    moov_body.extend_from_slice(&mp4_box(b"trak", &v_trak));

    // mvex -> trex
    let mut trex_p = Vec::with_capacity(20);
    trex_p.extend_from_slice(&1u32.to_be_bytes()); // track_ID
    trex_p.extend_from_slice(&1u32.to_be_bytes()); // default_sample_description_index
    trex_p.extend_from_slice(&(VIDEO_TIMESCALE / video_cfg.fps.max(1)).to_be_bytes());
    trex_p.extend_from_slice(&0u32.to_be_bytes());
    trex_p.extend_from_slice(&0u32.to_be_bytes());
    let mvex = mp4_box(b"mvex", &full_box(b"trex", 0, 0, &trex_p));
    moov_body.extend_from_slice(&mvex);

    mp4_box(b"moov", &moov_body)
}

fn build_moof(
    seq_number: u32,
    base_decode_time: u64,
    samples: &[(Vec<u8>, u32, bool)],
    data_offset: i32,
) -> Vec<u8> {
    let mfhd = full_box(b"mfhd", 0, 0, &seq_number.to_be_bytes());
    // tfhd: default-base-is-moof (0x020000)
    let tfhd = full_box(b"tfhd", 0, 0x02_0000, &1u32.to_be_bytes());
    let tfdt = full_box(b"tfdt", 1, 0, &base_decode_time.to_be_bytes());

    // trun flags: data-offset-present (0x01) | sample-duration (0x100) | sample-size (0x200) | sample-flags (0x400)
    let mut trun_p = Vec::with_capacity(8 + samples.len() * 12);
    trun_p.extend_from_slice(&(samples.len() as u32).to_be_bytes());
    trun_p.extend_from_slice(&data_offset.to_be_bytes());
    for (data, dur, is_key) in samples {
        trun_p.extend_from_slice(&dur.to_be_bytes());
        trun_p.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let flags: u32 = if *is_key { 0x0200_0000 } else { 0x0101_0000 };
        trun_p.extend_from_slice(&flags.to_be_bytes());
    }
    let trun = full_box(b"trun", 0, 0x00_0701, &trun_p);

    let mut traf_p = Vec::new();
    traf_p.extend_from_slice(&tfhd);
    traf_p.extend_from_slice(&tfdt);
    traf_p.extend_from_slice(&trun);
    let traf = mp4_box(b"traf", &traf_p);

    let mut moof_p = Vec::new();
    moof_p.extend_from_slice(&mfhd);
    moof_p.extend_from_slice(&traf);
    mp4_box(b"moof", &moof_p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use karec_core::TrackKind;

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
                    data: idr.clone(),
                },
                EncodedPacket {
                    track: TrackKind::Video,
                    pts_us: 16_667,
                    dts_us: 16_667,
                    duration_us: 16_667,
                    is_keyframe: false,
                    data: vec![0, 0, 0, 1, 0x41, 0x9A, 0x22, 0x33],
                },
            ],
            audio_desktop: vec![EncodedPacket {
                track: TrackKind::AudioDesktop,
                pts_us: 0,
                dts_us: 0,
                duration_us: 21_333,
                is_keyframe: true,
                data: vec![0xDE, 0x04, 0x00, 0x26],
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
            },
        );
        writer
            .write_video_packet(&EncodedPacket {
                track: TrackKind::Video,
                pts_us: 0,
                dts_us: 0,
                duration_us: 16_667,
                is_keyframe: true,
                data: idr,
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
}
