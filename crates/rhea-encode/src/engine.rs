//! Background capture/encode coordinator driving the GOP ring buffer and MP4 writers.

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::audio_gain::AudioGainState;
#[cfg(windows)]
use crate::packet_sink::RecordingSink;
use rhea_core::clock::timestamp_slug;
use rhea_core::diag::{self, Stage};
#[cfg(windows)]
use rhea_core::health::Finding;
use rhea_core::health::{CaptureWindow, describe_clip};
use rhea_core::{GopRingBuffer, LiveStats, ProbeReport, RecentClip, RecorderMode, RheaConfig};
use rhea_mux::{
    AudioTrackConfig, FragmentedMp4Writer, VideoColor, VideoTrackConfig, mux_faststart_mp4,
};

#[cfg(windows)]
const CAPTURE_COLOR: VideoColor = VideoColor::Bt709Limited;
#[cfg(not(windows))]
const CAPTURE_COLOR: VideoColor = VideoColor::Unspecified;

#[cfg(windows)]
const MAX_CAPTURE_FPS: u32 = 240;
#[cfg(not(windows))]
const MAX_CAPTURE_FPS: u32 = 30;

const LOG_INTERVAL: Duration = Duration::from_secs(10);
const DEBUG_LOG_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug)]
struct SharedEngine {
    mode: RecorderMode,
    config: RheaConfig,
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
    pub fn new(config: RheaConfig, probe: &ProbeReport) -> Self {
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
        let desktop = desktop_volume_pct.min(RheaConfig::MAX_AUDIO_VOLUME_PCT);
        let mic = mic_volume_pct.min(RheaConfig::MAX_AUDIO_VOLUME_PCT);
        self.audio_gains.set(desktop, mic);
        if let Ok(mut guard) = self.shared.lock() {
            guard.config.desktop_volume_pct = desktop;
            guard.config.mic_volume_pct = mic;
        }
    }

    pub fn update_config(&mut self, config: RheaConfig) {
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
            diag::log("settings changed, restarting capture");
            self.stop_worker();
            self.set_mode(mode);
        }
    }

    pub fn set_mode(&mut self, mode: RecorderMode) {
        diag::log(format!("mode {}", mode.badge_label()));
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
        let result = self.write_replay();
        if let Err(e) = &result {
            diag::log(format!("replay save failed: {e}"));
        }
        result
    }

    fn write_replay(&self) -> Result<PathBuf, String> {
        let snapshot_start = Instant::now();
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
                color: CAPTURE_COLOR,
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
        let snapshot_ms = (start - snapshot_start).as_millis();
        let mp4_bytes = mux_faststart_mp4(&snapshot, &video_cfg, audio_cfg.as_ref())
            .map_err(|e| format!("MP4 mux: {e}"))?;
        let mux_ms = start.elapsed().as_millis();

        fs::create_dir_all(&output_dir)
            .map_err(|e| format!("create output dir {}: {e}", output_dir.display()))?;
        let filename = format!("Rhea_{}.mp4", timestamp_slug());
        let final_path = output_dir.join(&filename);
        let tmp_path = output_dir.join(format!(".{filename}.tmp"));

        fs::write(&tmp_path, &mp4_bytes).map_err(|e| format!("write clip: {e}"))?;
        fs::rename(&tmp_path, &final_path).map_err(|e| format!("finalize clip: {e}"))?;

        let elapsed_ms = start.elapsed().as_millis();
        let pts: Vec<u64> = snapshot.video.iter().map(|p| p.pts_us).collect();
        diag::log(format!(
            "saved {filename} snapshot_ms={snapshot_ms} mux_ms={mux_ms} write_ms={} {}",
            elapsed_ms - mux_ms,
            describe_clip(&pts, video_cfg.fps.min(MAX_CAPTURE_FPS))
        ));
        let recent_clips = scan_recent_clips(&output_dir);
        if let Ok(mut guard) = self.shared.lock() {
            guard.stats.last_status_message = Some(format!(
                "Saved {filename} ({} in {elapsed_ms} ms)",
                rhea_core::format_bytes(mp4_bytes.len() as u64)
            ));
            guard.recent_clips = recent_clips;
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

    /// Cleanly stops active replay or manual recording before OS sleep/suspend so the
    /// fragmented MP4 is finalized and all GPU/DXGI/MFT/WASAPI handles are released before
    /// the display adapter powers down. Returns `true` if an active capture was stopped.
    pub fn stop_for_sleep(&mut self) -> bool {
        let prev_mode = self
            .shared
            .lock()
            .map(|g| g.mode)
            .unwrap_or(RecorderMode::Idle);
        let worker_running = self
            .worker
            .as_ref()
            .is_some_and(|handle| !handle.is_finished());
        if !prev_mode.is_active() && !worker_running {
            return false;
        }

        diag::log("stopping capture before sleep");
        self.stop_worker();

        let status = match prev_mode {
            RecorderMode::Recording => "Recording saved · stopped before sleep",
            _ => "Replay stopped before sleep",
        };
        if let Ok(mut guard) = self.shared.lock() {
            guard.mode = RecorderMode::Idle;
            guard.ring.clear();
            guard.stats.fps = 0.0;
            guard.stats.buffer_used_bytes = 0;
            guard.stats.buffer_duration_secs = 0.0;
            guard.stats.recording_elapsed_secs = 0;
            guard.stats.last_status_message = Some(status.into());
            if prev_mode == RecorderMode::Recording {
                guard.recent_clips = scan_recent_clips(&guard.config.output_dir);
            }
        }
        true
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
    diag::enter(Stage::Starting);
    diag::log(format!(
        "capture starting: {} {} fps {} {} kbps",
        config.codec.label(),
        config.fps,
        config.resolution.label(),
        config.bitrate_kbps
    ));

    #[cfg(windows)]
    {
        run_windows_worker(shared, audio_gains, stop, config);
    }

    #[cfg(target_os = "linux")]
    {
        let _ = audio_gains;
        run_linux_worker(shared, stop, config);
    }

    diag::enter(Stage::Idle);
    diag::log("capture stopped");
}

fn log_interval() -> Duration {
    if diag::debug_enabled() {
        DEBUG_LOG_INTERVAL
    } else {
        LOG_INTERVAL
    }
}

#[cfg(windows)]
fn log_session(session: &crate::windows_impl::WindowsCaptureSession, bitrate_kbps: u32) {
    diag::log(format!(
        "encoder {} {} {}x{}@{} {bitrate_kbps}kbps zero_copy={} {}",
        session.encoder_name,
        session.codec.label(),
        session.width,
        session.height,
        session.fps,
        session.zero_copy,
        session.settings,
    ));
}

#[cfg(windows)]
fn sleep_interruptible(stop: &AtomicBool, total: Duration) {
    let deadline = Instant::now() + total;
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let chunk = (deadline - now).min(Duration::from_millis(25));
        thread::sleep(chunk);
    }
}

#[cfg(windows)]
fn run_windows_worker(
    shared: Arc<Mutex<SharedEngine>>,
    audio_gains: Arc<AudioGainState>,
    stop: Arc<AtomicBool>,
    config: RheaConfig,
) {
    const MAX_REBUILD_FAILURES: u32 = 10;
    const MAX_SLOW_FRAME_LINES: u32 = 5;
    const REPEATED_ERROR_INTERVAL: Duration = Duration::from_secs(10);

    let mmcss = crate::win_sched::MmcssGuard::new(windows::core::w!("Capture"));
    let unthrottled = crate::win_sched::disable_background_throttling();

    let session_start = Instant::now();
    let mut session = match crate::windows_impl::WindowsCaptureSession::start(
        config.codec,
        config.gpu_preference.as_opt(),
        config.resolution,
        config.fps,
        config.bitrate_kbps,
        session_start,
    ) {
        Ok(s) => Some(s),
        Err(err) => {
            diag::log(format!("capture could not start: {err}"));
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

    if let Some(warn) = &audio_warning {
        diag::log(format!("audio: {warn}"));
    }
    let mut session_dims = (1920u32, 1080u32);
    if let Some(s) = session.as_ref() {
        session_dims = (s.width, s.height);
        if let Ok(mut g) = shared.lock() {
            g.active_width = s.width;
            g.active_height = s.height;
            g.audio_config = active_audio_cfg;
            g.stats.active_vendor = s.encoder_vendor;
            g.stats.active_encoder_label = format!("{} · {}", s.encoder_name, s.codec.label());
            g.stats.zero_copy = s.zero_copy;
            if let Some(warn) = audio_warning {
                g.stats.last_status_message = Some(warn);
            }
        }
    }

    diag::log(format!(
        "windows {} mmcss={} unthrottled={unthrottled}",
        crate::win_sysinfo::windows_version(),
        mmcss.is_active()
    ));
    if let Some(s) = session.as_ref() {
        log_session(s, config.bitrate_kbps);
    }
    let mut monitor = crate::win_sysinfo::SystemMonitor::start();
    let mut store_us = 0u64;
    let mut slow_frame_lines = 0u32;
    let mut last_error: Option<(String, Instant)> = None;
    let mut log_window_start = Instant::now();
    let mut log_packets = 0u32;

    let mut recording: Option<RecordingSink> = None;
    let mut fmp4_dims: Option<(u32, u32)> = None;
    let mut rec_start: Option<Instant> = None;
    let mut fps_window_start = Instant::now();
    let mut fps_frames = 0u32;
    let mut audio_packets = Vec::with_capacity(32);
    let mut rebuild_failures = 0u32;

    while !stop.load(Ordering::Relaxed) {
        let mode = match shared.lock() {
            Ok(g) => g.mode,
            Err(_) => break,
        };
        if mode == RecorderMode::Idle {
            break;
        }

        if mode != RecorderMode::Recording
            && let Some(sink) = recording.take()
        {
            drop(sink);
            fmp4_dims = None;
            rec_start = None;
            let clips = scan_recent_clips(&config.output_dir);
            if let Ok(mut g) = shared.lock() {
                g.recent_clips = clips;
            }
        }

        if let Some(audio) = audio_session.as_ref() {
            audio.drain_packets(&mut audio_packets);
        }

        if session.is_none() {
            diag::enter(Stage::Starting);
            match crate::windows_impl::WindowsCaptureSession::start(
                config.codec,
                config.gpu_preference.as_opt(),
                config.resolution,
                config.fps,
                config.bitrate_kbps,
                session_start,
            ) {
                Ok(new_s) => {
                    rebuild_failures = 0;
                    let new_dims = (new_s.width, new_s.height);
                    if fmp4_dims.is_some_and(|d| d != new_dims)
                        && let Some(sink) = recording.take()
                    {
                        drop(sink);
                        fmp4_dims = None;
                        rec_start = None;
                    }
                    session_dims = new_dims;
                    if let Ok(mut g) = shared.lock() {
                        g.active_width = new_s.width;
                        g.active_height = new_s.height;
                        g.stats.active_vendor = new_s.encoder_vendor;
                        g.stats.active_encoder_label =
                            format!("{} · {}", new_s.encoder_name, new_s.codec.label());
                        g.stats.zero_copy = new_s.zero_copy;
                        g.stats.last_status_message = None;
                    }
                    log_session(&new_s, config.bitrate_kbps);
                    session = Some(new_s);
                }
                Err(err) => {
                    rebuild_failures = rebuild_failures.saturating_add(1);
                    diag::enter(Stage::Starting);
                    diag::log(format!(
                        "capture restart attempt {rebuild_failures} failed: {err}"
                    ));
                    if let Ok(mut g) = shared.lock() {
                        g.stats.dropped_frames += 1;
                        g.stats.last_status_message = Some(err);
                        if rebuild_failures >= MAX_REBUILD_FAILURES {
                            g.mode = RecorderMode::Idle;
                        }
                    }
                    if rebuild_failures >= MAX_REBUILD_FAILURES {
                        break;
                    }
                    sleep_interruptible(&stop, Duration::from_millis(500));
                    continue;
                }
            }
        }

        let Some(active_session) = session.as_mut() else {
            continue;
        };

        if mode == RecorderMode::Recording && recording.is_none() {
            let _ = fs::create_dir_all(&config.output_dir);
            let path = config
                .output_dir
                .join(format!("Rhea_Rec_{}.mp4", timestamp_slug()));
            if let Ok(file) = File::create(&path) {
                recording = Some(RecordingSink::spawn(FragmentedMp4Writer::with_audio(
                    BufWriter::new(file),
                    VideoTrackConfig {
                        codec: config.codec,
                        width: session_dims.0,
                        height: session_dims.1,
                        fps: active_session.fps,
                        color: CAPTURE_COLOR,
                    },
                    active_audio_tracks.clone(),
                )));
                fmp4_dims = Some(session_dims);
                rec_start = Some(Instant::now());
                if let Ok(mut g) = shared.lock() {
                    g.record_file = Some(path);
                }
            }
        }

        let step = active_session.step();
        let packets = active_session.take_packets();
        let skipped = active_session.take_skipped_frames();
        fps_frames += packets.len() as u32;
        log_packets += packets.len() as u32;

        diag::enter(Stage::Storing);
        let store_start = Instant::now();
        if let Some(sink) = recording.as_ref() {
            for pkt in packets.iter().chain(&audio_packets) {
                sink.write(pkt);
            }
        }
        if let Ok(mut g) = shared.lock() {
            g.stats.dropped_frames += skipped;
            if g.mode == RecorderMode::Armed {
                for pkt in packets.into_iter().chain(audio_packets.drain(..)) {
                    g.ring.push(pkt);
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
        audio_packets.clear();

        let frame_store_us = store_start.elapsed().as_micros() as u64;
        store_us = store_us.max(frame_store_us);

        if diag::debug_enabled() && slow_frame_lines < MAX_SLOW_FRAME_LINES {
            let (late_us, stages) = active_session.last_frame();
            let slowest = [
                late_us,
                stages.acquire_us,
                stages.convert_us,
                stages.encoder_us,
                frame_store_us,
            ];
            let period_us = 1_000_000 / u64::from(active_session.fps.max(1));
            if slowest.iter().any(|&us| us > period_us) {
                slow_frame_lines += 1;
                let [late, acquire, convert, encoder, store] = slowest.map(|us| us as f32 / 1000.0);
                diag::log(format!(
                    "slow frame late_ms={late:.1} acquire_ms={acquire:.1} convert_ms={convert:.1} encoder_ms={encoder:.1} store_ms={store:.1}"
                ));
            }
        }

        let log_elapsed = log_window_start.elapsed();
        if log_elapsed >= log_interval() {
            let mut window = CaptureWindow {
                seconds: log_elapsed.as_secs_f32(),
                encoded_frames: log_packets,
                audio_gaps: audio_session.as_ref().map_or(0, |a| a.take_underruns()),
                ..active_session.take_health()
            };
            window.stages.store_us = store_us;
            diag::log(window.to_line());
            if diag::debug_enabled() {
                diag::log(monitor.sample(active_session.device()));
            }
            log_packets = 0;
            store_us = 0;
            slow_frame_lines = 0;
            log_window_start = Instant::now();
        }

        match step {
            Ok(()) => {}
            Err(crate::windows_impl::CaptureStepError::Transient(err)) => {
                let repeated = last_error.as_ref().is_some_and(|(previous, at)| {
                    *previous == err && at.elapsed() < REPEATED_ERROR_INTERVAL
                });
                if !repeated {
                    diag::log(format!(
                        "capture interrupted: {err} {}",
                        Finding::CaptureInterrupted.tag()
                    ));
                    last_error = Some((err.clone(), Instant::now()));
                }
                if let Ok(mut g) = shared.lock() {
                    g.stats.dropped_frames += 1;
                    g.stats.last_status_message = Some(err);
                }
                sleep_interruptible(&stop, Duration::from_millis(150));
            }
            Err(crate::windows_impl::CaptureStepError::NeedsRebuild(err)) => {
                diag::log(format!(
                    "capture restarting: {err} {}",
                    Finding::CaptureInterrupted.tag()
                ));
                // Drop stale D3D11/DXGI/MFT session completely BEFORE allocating a replacement.
                session = None;
                if let Ok(mut g) = shared.lock() {
                    g.stats.dropped_frames += 1;
                    g.stats.last_status_message = Some(format!("Resetting capture: {err}"));
                }
                sleep_interruptible(&stop, Duration::from_millis(250));
            }
        }
    }

    diag::enter(Stage::Stopping);
    drop(audio_session);
    if let Some(sink) = recording.take() {
        drop(sink);
        let clips = scan_recent_clips(&config.output_dir);
        if let Ok(mut g) = shared.lock() {
            g.recent_clips = clips;
        }
    }
}

#[cfg(target_os = "linux")]
fn run_linux_worker(shared: Arc<Mutex<SharedEngine>>, stop: Arc<AtomicBool>, config: RheaConfig) {
    let mut fmp4_writer: Option<FragmentedMp4Writer<BufWriter<File>>> = None;
    let mut rec_start: Option<Instant> = None;
    let mut frame_idx = 0u64;
    let start_clock = Instant::now();
    let mut fps_window_start = Instant::now();
    let mut fps_frames = 0u32;
    let mut window = CaptureWindow::default();
    let mut log_window_start = Instant::now();

    // On Linux Wayland/Niri, capture via pure-Rust zwlr_screencopy_manager_v1.
    // Encode with pure-Rust H.264 I-PCM baseline scaled cleanly to keep CPU low on Wayland SHM capture.
    let target_fps = config.fps.clamp(1, MAX_CAPTURE_FPS);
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

        if log_window_start.elapsed() >= log_interval() {
            window.seconds = log_window_start.elapsed().as_secs_f32();
            window.target_fps = target_fps;
            diag::log(std::mem::take(&mut window).to_line());
            log_window_start = Instant::now();
        }

        diag::enter(Stage::Acquiring);
        if let Some(frame) = crate::linux::capture_wayland_frame() {
            let acquired = tick_start.elapsed();
            window.stages.acquire_us = window.stages.acquire_us.max(acquired.as_micros() as u64);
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
            let pkt = rhea_core::EncodedPacket {
                track: rhea_core::TrackKind::Video,
                pts_us,
                dts_us: pts_us,
                duration_us: frame_period.as_micros() as u32,
                is_keyframe: true,
                data: data.into(),
            };
            let encoded = tick_start.elapsed() - acquired;
            window.stages.encoder_us = window.stages.encoder_us.max(encoded.as_micros() as u64);
            window.encoded_frames += 1;
            window.new_frames += 1;
            window.screen_updates += 1;
            frame_idx += 1;
            fps_frames += 1;

            if mode == RecorderMode::Recording && fmp4_writer.is_none() {
                let _ = fs::create_dir_all(&config.output_dir);
                let path = config
                    .output_dir
                    .join(format!("Rhea_Rec_{}.mp4", timestamp_slug()));
                if let Ok(file) = File::create(&path) {
                    fmp4_writer = Some(FragmentedMp4Writer::new(
                        BufWriter::new(file),
                        VideoTrackConfig {
                            codec: rhea_core::VideoCodec::H264,
                            width: enc_w,
                            height: enc_h,
                            fps: target_fps,
                            color: VideoColor::Unspecified,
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
            window.dropped_frames += 1;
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
        window.max_late_us = window
            .max_late_us
            .max(spent.saturating_sub(frame_period).as_micros() as u64);
    }
    diag::enter(Stage::Stopping);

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_for_sleep_is_noop_when_idle() {
        let mut engine = CaptureEngine::new(RheaConfig::default(), &ProbeReport::default());
        assert!(!engine.stop_for_sleep());
        let (mode, stats, _) = engine.snapshot_ui();
        assert_eq!(mode, RecorderMode::Idle);
        assert_eq!(stats.last_status_message, None);
    }

    #[test]
    fn stop_for_sleep_transitions_armed_and_recording_to_idle() {
        let mut engine = CaptureEngine::new(RheaConfig::default(), &ProbeReport::default());
        if let Ok(mut guard) = engine.shared.lock() {
            guard.mode = RecorderMode::Armed;
        }
        assert!(engine.stop_for_sleep());
        let (mode, stats, _) = engine.snapshot_ui();
        assert_eq!(mode, RecorderMode::Idle);
        assert_eq!(
            stats.last_status_message.as_deref(),
            Some("Replay stopped before sleep")
        );

        if let Ok(mut guard) = engine.shared.lock() {
            guard.mode = RecorderMode::Recording;
        }
        assert!(engine.stop_for_sleep());
        let (mode, stats, _) = engine.snapshot_ui();
        assert_eq!(mode, RecorderMode::Idle);
        assert_eq!(
            stats.last_status_message.as_deref(),
            Some("Recording saved · stopped before sleep")
        );
    }
}
