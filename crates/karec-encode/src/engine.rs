//! Background capture/encode coordinator driving the GOP ring buffer and MP4 writers.

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::audio_gain::AudioGainState;
use karec_core::{GopRingBuffer, KarecConfig, LiveStats, ProbeReport, RecentClip, RecorderMode};
use karec_mux::{AudioTrackConfig, FragmentedMp4Writer, VideoTrackConfig, mux_faststart_mp4};

#[derive(Debug)]
struct SharedEngine {
    mode: RecorderMode,
    config: KarecConfig,
    ring: GopRingBuffer,
    stats: LiveStats,
    recent_clips: Vec<RecentClip>,
    active_width: u32,
    active_height: u32,
    audio_config: AudioTrackConfig,
    save_requested: bool,
    record_file: Option<PathBuf>,
}

pub struct CaptureEngine {
    shared: Arc<Mutex<SharedEngine>>,
    audio_gains: Arc<AudioGainState>,
    stop_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl CaptureEngine {
    pub fn new(config: KarecConfig, probe: &ProbeReport) -> Self {
        let mut stats = LiveStats {
            buffer_cap_bytes: config.ring_budget_bytes(),
            ..LiveStats::default()
        };
        if let Some(sel) = probe.select_encoder(
            config.codec,
            config.gpu_preference.as_opt(),
            config.display_id.as_deref(),
        ) {
            stats.active_vendor = sel.encoder.vendor;
            stats.active_encoder_label =
                format!("{} · {}", sel.encoder.name, sel.encoder.codec.label());
            stats.zero_copy = sel.zero_copy;
        }

        let recent_clips = scan_recent_clips(&config.output_dir);
        let ring = GopRingBuffer::new(config.ring_budget_bytes(), config.replay_seconds);
        let audio_gains = Arc::new(AudioGainState::new(
            config.desktop_volume_pct,
            config.mic_volume_pct,
        ));

        let shared = Arc::new(Mutex::new(SharedEngine {
            mode: RecorderMode::Idle,
            config,
            ring,
            stats,
            recent_clips,
            active_width: 1920,
            active_height: 1080,
            audio_config: AudioTrackConfig::default(),
            save_requested: false,
            record_file: None,
        }));

        Self {
            shared,
            audio_gains,
            stop_flag: Arc::new(AtomicBool::new(false)),
            worker: None,
        }
    }

    /// Live-updates software recording volume gains without restarting capture or clearing
    /// the replay buffer.
    pub fn set_audio_volumes(&self, desktop_volume_pct: u8, mic_volume_pct: u8) {
        let desktop = desktop_volume_pct.min(KarecConfig::MAX_AUDIO_VOLUME_PCT);
        let mic = mic_volume_pct.min(KarecConfig::MAX_AUDIO_VOLUME_PCT);
        self.audio_gains.set(desktop, mic);
        if let Ok(mut guard) = self.shared.lock() {
            guard.config.desktop_volume_pct = desktop;
            guard.config.mic_volume_pct = mic;
        }
    }

    pub fn update_config(&mut self, config: KarecConfig) {
        self.audio_gains
            .set(config.desktop_volume_pct, config.mic_volume_pct);
        let mut restart_mode: Option<RecorderMode> = None;
        if let Ok(mut guard) = self.shared.lock() {
            let pipeline_changed = guard.config.codec != config.codec
                || guard.config.resolution != config.resolution
                || guard.config.fps != config.fps
                || guard.config.bitrate_kbps != config.bitrate_kbps
                || guard.config.gpu_preference != config.gpu_preference
                || guard.config.desktop_audio_enabled != config.desktop_audio_enabled
                || guard.config.desktop_audio_device_id != config.desktop_audio_device_id
                || guard.config.mic_enabled != config.mic_enabled
                || guard.config.mic_device_id != config.mic_device_id
                || guard.config.audio_mix_mode != config.audio_mix_mode;
            let budget = config.ring_budget_bytes();
            let secs = config.replay_seconds;
            guard.ring.reconfigure(budget, secs);
            guard.stats.buffer_cap_bytes = budget;
            guard.recent_clips = scan_recent_clips(&config.output_dir);
            guard.config = config;
            if pipeline_changed && guard.mode.is_active() {
                guard.ring.clear();
                guard.stats.buffer_used_bytes = 0;
                guard.stats.buffer_duration_secs = 0.0;
                restart_mode = Some(guard.mode);
            }
        }
        if let Some(mode) = restart_mode {
            self.stop_worker();
            self.set_mode(mode);
        }
    }

    pub fn set_mode(&mut self, mode: RecorderMode) {
        match mode {
            RecorderMode::Idle => {
                self.stop_worker();
                if let Ok(mut guard) = self.shared.lock() {
                    guard.mode = RecorderMode::Idle;
                    guard.ring.clear();
                    guard.stats.fps = 0.0;
                    guard.stats.buffer_used_bytes = 0;
                    guard.stats.buffer_duration_secs = 0.0;
                    guard.stats.recording_elapsed_secs = 0;
                }
            }
            RecorderMode::Armed | RecorderMode::Recording => {
                if let Ok(mut guard) = self.shared.lock() {
                    guard.mode = mode;
                    guard.stats.last_status_message = None;
                    guard.stats.dropped_frames = 0;
                    if mode == RecorderMode::Recording {
                        guard.stats.recording_elapsed_secs = 0;
                    }
                }
                self.ensure_worker_running();
            }
            RecorderMode::Flushing => {}
        }
    }

    pub fn save_replay(&self) -> Result<PathBuf, String> {
        let (snapshot, video_cfg, audio_cfg, output_dir) = {
            let mut guard = self
                .shared
                .lock()
                .map_err(|_| "engine lock poisoned".to_string())?;
            let snap = guard
                .ring
                .snapshot(guard.config.replay_seconds)
                .ok_or_else(|| "Replay buffer is empty — arm replay first".to_string())?;
            let vcfg = VideoTrackConfig {
                codec: guard.config.codec,
                width: guard.active_width,
                height: guard.active_height,
                fps: guard.config.fps,
            };
            let acfg = if !snap.audio_desktop.is_empty() || !snap.audio_mic.is_empty() {
                Some(guard.audio_config.clone())
            } else {
                None
            };
            let out_dir = guard.config.output_dir.clone();
            guard.save_requested = false;
            (snap, vcfg, acfg, out_dir)
        };

        let start = Instant::now();
        let mp4_bytes = mux_faststart_mp4(&snapshot, &video_cfg, audio_cfg.as_ref())
            .map_err(|e| format!("MP4 mux: {e}"))?;

        fs::create_dir_all(&output_dir)
            .map_err(|e| format!("create output dir {}: {e}", output_dir.display()))?;
        let filename = format!("Karec_{}.mp4", timestamp_slug());
        let final_path = output_dir.join(&filename);
        let tmp_path = output_dir.join(format!(".{filename}.tmp"));

        fs::write(&tmp_path, &mp4_bytes).map_err(|e| format!("write clip: {e}"))?;
        fs::rename(&tmp_path, &final_path).map_err(|e| format!("finalize clip: {e}"))?;

        let elapsed_ms = start.elapsed().as_millis();
        if let Ok(mut guard) = self.shared.lock() {
            guard.stats.last_status_message = Some(format!(
                "Saved {filename} ({} in {elapsed_ms} ms)",
                karec_core::format_bytes(mp4_bytes.len() as u64)
            ));
            guard.recent_clips = scan_recent_clips(&output_dir);
        }

        Ok(final_path)
    }

    pub fn snapshot_ui(&self) -> (RecorderMode, LiveStats, Vec<RecentClip>) {
        if let Ok(guard) = self.shared.lock() {
            (guard.mode, guard.stats.clone(), guard.recent_clips.clone())
        } else {
            (RecorderMode::Idle, LiveStats::default(), Vec::new())
        }
    }

    pub fn shutdown(&mut self) {
        self.stop_worker();
    }

    fn ensure_worker_running(&mut self) {
        if let Some(handle) = self.worker.as_ref() {
            if !handle.is_finished() {
                return;
            }
            self.stop_worker();
        }
        self.stop_flag.store(false, Ordering::SeqCst);
        let shared = Arc::clone(&self.shared);
        let audio_gains = Arc::clone(&self.audio_gains);
        let stop = Arc::clone(&self.stop_flag);
        self.worker = Some(thread::spawn(move || {
            capture_worker_loop(shared, audio_gains, stop)
        }));
    }

    fn stop_worker(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CaptureEngine {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

fn capture_worker_loop(
    shared: Arc<Mutex<SharedEngine>>,
    audio_gains: Arc<AudioGainState>,
    stop: Arc<AtomicBool>,
) {
    let config = {
        let Ok(g) = shared.lock() else { return };
        g.config.clone()
    };

    #[cfg(windows)]
    {
        run_windows_worker(shared, audio_gains, stop, config);
    }

    #[cfg(target_os = "linux")]
    {
        let _ = audio_gains;
        run_linux_worker(shared, stop, config);
    }
}

#[cfg(windows)]
fn run_windows_worker(
    shared: Arc<Mutex<SharedEngine>>,
    audio_gains: Arc<AudioGainState>,
    stop: Arc<AtomicBool>,
    config: KarecConfig,
) {
    let session_start = Instant::now();
    let mut session = match crate::windows_impl::WindowsCaptureSession::start(
        config.codec,
        config.gpu_preference.as_opt(),
        config.resolution,
        config.fps,
        config.bitrate_kbps,
        session_start,
    ) {
        Ok(s) => s,
        Err(err) => {
            if let Ok(mut g) = shared.lock() {
                g.stats.last_status_message = Some(err);
                g.mode = RecorderMode::Idle;
            }
            return;
        }
    };

    let audio_req = crate::win_audio::AudioSessionConfig {
        desktop_enabled: config.desktop_audio_enabled,
        desktop_device_id: config.desktop_audio_device_id.clone(),
        mic_enabled: config.mic_enabled,
        mic_device_id: config.mic_device_id.clone(),
        gains: audio_gains,
        mix_mode: config.audio_mix_mode,
    };

    let mut audio_warning: Option<String> = None;
    let audio_session = if audio_req.any_enabled() {
        match crate::win_audio::WindowsAudioSession::start(audio_req.clone(), session_start) {
            Ok(a) => {
                audio_warning = a.warning.clone();
                Some(a)
            }
            Err(err) => {
                audio_warning = Some(format!("Audio off: {err}"));
                None
            }
        }
    } else {
        None
    };

    let active_audio_cfg = audio_session
        .as_ref()
        .map(|a| a.audio_config.clone())
        .unwrap_or_default();
    let active_audio_tracks = audio_session
        .as_ref()
        .map(|a| {
            a.active_tracks
                .iter()
                .map(|&kind| (kind, active_audio_cfg.clone()))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    if let Ok(mut g) = shared.lock() {
        g.active_width = session.width;
        g.active_height = session.height;
        g.audio_config = active_audio_cfg;
        g.stats.active_vendor = session.encoder_vendor;
        g.stats.active_encoder_label =
            format!("{} · {}", session.encoder_name, session.codec.label());
        g.stats.zero_copy = session.zero_copy;
        if let Some(warn) = audio_warning {
            g.stats.last_status_message = Some(warn);
        }
    }

    let mut fmp4_writer: Option<FragmentedMp4Writer<BufWriter<File>>> = None;
    let mut rec_start: Option<Instant> = None;
    let mut fps_window_start = Instant::now();
    let mut fps_frames = 0u32;
    let mut audio_packets = Vec::with_capacity(32);

    while !stop.load(Ordering::Relaxed) {
        let mode = match shared.lock() {
            Ok(g) => g.mode,
            Err(_) => break,
        };
        if mode == RecorderMode::Idle {
            break;
        }

        if mode != RecorderMode::Recording
            && let Some(writer) = fmp4_writer.take()
        {
            let _ = writer.finish();
            rec_start = None;
            if let Ok(mut g) = shared.lock() {
                g.recent_clips = scan_recent_clips(&g.config.output_dir);
            }
        }

        if mode == RecorderMode::Recording && fmp4_writer.is_none() {
            let _ = fs::create_dir_all(&config.output_dir);
            let path = config
                .output_dir
                .join(format!("Karec_Rec_{}.mp4", timestamp_slug()));
            if let Ok(file) = File::create(&path) {
                fmp4_writer = Some(FragmentedMp4Writer::with_audio(
                    BufWriter::new(file),
                    VideoTrackConfig {
                        codec: config.codec,
                        width: session.width,
                        height: session.height,
                        fps: session.fps,
                    },
                    active_audio_tracks.clone(),
                ));
                rec_start = Some(Instant::now());
                if let Ok(mut g) = shared.lock() {
                    g.record_file = Some(path);
                }
            }
        }

        audio_packets.clear();
        if let Some(audio) = audio_session.as_ref() {
            audio.drain_packets(&mut audio_packets);
        }

        match session.step(33) {
            Ok(packets) => {
                if !packets.is_empty() {
                    fps_frames += packets.len() as u32;
                }
                if let Ok(mut g) = shared.lock() {
                    for pkt in packets {
                        if let Some(writer) = fmp4_writer.as_mut() {
                            let _ = writer.write_video_packet(&pkt);
                        }
                        if g.mode == RecorderMode::Armed {
                            g.ring.push(pkt);
                        }
                    }
                    for apkt in audio_packets.drain(..) {
                        if let Some(writer) = fmp4_writer.as_mut() {
                            let _ = writer.write_audio_packet(&apkt);
                        }
                        if g.mode == RecorderMode::Armed {
                            g.ring.push(apkt);
                        }
                    }
                    g.stats.buffer_used_bytes = g.ring.used_bytes();
                    g.stats.buffer_duration_secs = g.ring.duration_us() as f32 / 1_000_000.0;
                    if let Some(rs) = rec_start {
                        g.stats.recording_elapsed_secs = rs.elapsed().as_secs();
                    }
                    let elapsed = fps_window_start.elapsed();
                    if elapsed >= Duration::from_secs(1) {
                        g.stats.fps = fps_frames as f32 / elapsed.as_secs_f32();
                        fps_frames = 0;
                        fps_window_start = Instant::now();
                    }
                }
            }
            Err(err) => {
                if let Ok(mut g) = shared.lock() {
                    g.stats.dropped_frames += 1;
                    g.stats.last_status_message = Some(err);
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
    }

    drop(audio_session);
    if let Some(writer) = fmp4_writer.take() {
        let _ = writer.finish();
        if let Ok(mut g) = shared.lock() {
            g.recent_clips = scan_recent_clips(&g.config.output_dir);
        }
    }
}

#[cfg(target_os = "linux")]
fn run_linux_worker(shared: Arc<Mutex<SharedEngine>>, stop: Arc<AtomicBool>, config: KarecConfig) {
    let mut fmp4_writer: Option<FragmentedMp4Writer<BufWriter<File>>> = None;
    let mut rec_start: Option<Instant> = None;
    let mut frame_idx = 0u64;
    let start_clock = Instant::now();
    let mut fps_window_start = Instant::now();
    let mut fps_frames = 0u32;

    // On Linux Wayland/Niri, capture via pure-Rust zwlr_screencopy_manager_v1.
    // Encode with pure-Rust H.264 I-PCM baseline scaled cleanly to keep CPU low on Wayland SHM capture.
    let target_fps = config.fps.clamp(1, 30);
    let frame_period = Duration::from_micros(1_000_000 / target_fps as u64);

    while !stop.load(Ordering::Relaxed) {
        let tick_start = Instant::now();
        let mode = match shared.lock() {
            Ok(g) => g.mode,
            Err(_) => break,
        };
        if mode == RecorderMode::Idle {
            break;
        }

        if let Some(frame) = crate::linux::capture_wayland_frame() {
            // Keep SHM software-fallback I-PCM frames compact (640x360 aligned to 16px) so ring buffer stays fast.
            let enc_w = ((frame.width.min(640)) / 16).max(1) * 16;
            let enc_h = ((frame.height.min(360)) / 16).max(1) * 16;
            let data = crate::h264_ipcm::encode_bgra_idr_annex_b(
                &frame.bgra,
                frame.width,
                frame.height,
                enc_w,
                enc_h,
                frame_idx as u32,
            );
            let pts_us = start_clock.elapsed().as_micros() as u64;
            let pkt = karec_core::EncodedPacket {
                track: karec_core::TrackKind::Video,
                pts_us,
                dts_us: pts_us,
                duration_us: frame_period.as_micros() as u32,
                is_keyframe: true,
                data,
            };
            frame_idx += 1;
            fps_frames += 1;

            if mode == RecorderMode::Recording && fmp4_writer.is_none() {
                let _ = fs::create_dir_all(&config.output_dir);
                let path = config
                    .output_dir
                    .join(format!("Karec_Rec_{}.mp4", timestamp_slug()));
                if let Ok(file) = File::create(&path) {
                    fmp4_writer = Some(FragmentedMp4Writer::new(
                        BufWriter::new(file),
                        VideoTrackConfig {
                            codec: karec_core::VideoCodec::H264,
                            width: enc_w,
                            height: enc_h,
                            fps: target_fps,
                        },
                    ));
                    rec_start = Some(Instant::now());
                    if let Ok(mut g) = shared.lock() {
                        g.record_file = Some(path);
                    }
                }
            }

            if let Ok(mut g) = shared.lock() {
                g.active_width = enc_w;
                g.active_height = enc_h;
                if let Some(writer) = fmp4_writer.as_mut() {
                    let _ = writer.write_video_packet(&pkt);
                }
                if g.mode == RecorderMode::Armed {
                    g.ring.push(pkt);
                }
                g.stats.buffer_used_bytes = g.ring.used_bytes();
                g.stats.buffer_duration_secs = g.ring.duration_us() as f32 / 1_000_000.0;
                if let Some(rs) = rec_start {
                    g.stats.recording_elapsed_secs = rs.elapsed().as_secs();
                }
                let elapsed = fps_window_start.elapsed();
                if elapsed >= Duration::from_secs(1) {
                    g.stats.fps = fps_frames as f32 / elapsed.as_secs_f32();
                    fps_frames = 0;
                    fps_window_start = Instant::now();
                }
            }
        } else {
            if let Ok(mut g) = shared.lock() {
                g.stats.dropped_frames += 1;
            }
            thread::sleep(Duration::from_millis(100));
            continue;
        }

        let spent = tick_start.elapsed();
        if spent < frame_period {
            thread::sleep(frame_period - spent);
        }
    }

    if let Some(writer) = fmp4_writer.take() {
        let _ = writer.finish();
        if let Ok(mut g) = shared.lock() {
            g.recent_clips = scan_recent_clips(&g.config.output_dir);
        }
    }
}

pub fn scan_recent_clips(dir: &Path) -> Vec<RecentClip> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(SystemTime, RecentClip)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_mp4 = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("mp4"));
        if !is_mp4 {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let size_bytes = meta.len();
        // Estimate duration from file size @ 12 Mbps if metadata not parsed.
        let est_secs = ((size_bytes as f32) / (1_500_000.0)).max(1.0);
        found.push((
            mtime,
            RecentClip {
                file_name,
                path,
                size_bytes,
                duration_secs: est_secs,
                timestamp_label: relative_time_label(mtime),
            },
        ));
    }
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    found.into_iter().take(8).map(|(_, c)| c).collect()
}

fn timestamp_slug() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Compact UTC-ish numeric slug without pulling chrono.
    let days = secs / 86_400;
    let tod = secs % 86_400;
    let h = tod / 3600;
    let m = (tod % 3600) / 60;
    let s = tod % 60;
    let (y, mo, d) = civil_from_days(days as i64);
    format!("{y:04}-{mo:02}-{d:02}_{h:02}-{m:02}-{s:02}")
}

/// Howard Hinnant's civil-from-days algorithm (zero external date crates).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn relative_time_label(mtime: SystemTime) -> String {
    let Ok(age) = SystemTime::now().duration_since(mtime) else {
        return "just now".into();
    };
    let s = age.as_secs();
    if s < 60 {
        "just now".into()
    } else if s < 3600 {
        format!("{}m ago", s / 60)
    } else if s < 86_400 {
        format!("{}h ago", s / 3600)
    } else {
        format!("{}d ago", s / 86_400)
    }
}
