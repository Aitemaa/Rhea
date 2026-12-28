//! Pure-Rust Windows WASAPI audio device enumeration, desktop loopback + microphone capture,
//! 48 kHz stereo resampling/mixing, and Media Foundation AAC-LC encoding.

use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError, TrySendError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::audio_fifo::{AudioFifo, CUSHION_FRAMES};
use crate::audio_gain::{AudioGainState, SourceChoice, ramp_gain, soft_limit_f32_to_i16};
use rhea_core::{AudioDeviceInfo, AudioDeviceKind, AudioMixMode, EncodedPacket, TrackKind, diag};
use rhea_mux::{AudioCodec, AudioTrackConfig};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    DEVICE_STATE_ACTIVE, EDataFlow, IAudioCaptureClient, IAudioClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
    eCapture, eConsole, eRender,
};
use windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, MF_MT_AAC_PAYLOAD_TYPE,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_MT_USER_DATA, MF_VERSION, MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Audio, MFSTARTUP_LITE, MFShutdown, MFStartup,
    MFT_CATEGORY_AUDIO_ENCODER, MFT_ENUM_FLAG_LOCALMFT, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_END_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MFTEnumEx,
};
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::core::{GUID, PCWSTR, w};

const TARGET_SAMPLE_RATE: u32 = 48_000;
const TARGET_CHANNELS: u16 = 2;
const AAC_FRAME_SAMPLES: usize = 1024;
const AAC_FRAME_DURATION_US: u32 = 21_333; // 1024 / 48000 s
const AAC_FRAME_DURATION_100NS: i64 = 213_333;
const AAC_BITRATE_BYTES_PER_SEC: u32 = 24_000; // 192 kbps stereo AAC-LC
const WASAPI_BUFFER_100NS: i64 = 5_000_000;
const REOPEN_INTERVAL: Duration = Duration::from_secs(2);

/// Enumerates active Windows WASAPI render (desktop output) and capture (microphone) endpoints.
pub fn enumerate_windows_audio_devices() -> (Vec<AudioDeviceInfo>, Vec<AudioDeviceInfo>) {
    // SAFETY: COM initialization is balanced with `CoUninitialize` below if it succeeded.
    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();

    let (outputs, inputs) =
        // SAFETY: creating the standard Windows MMDeviceEnumerator COM object.
        if let Ok(enumerator) = unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
            let outs = enumerate_flow(&enumerator, eRender, AudioDeviceKind::Output);
            let ins = enumerate_flow(&enumerator, eCapture, AudioDeviceKind::Input);
            (outs, ins)
        } else {
            (Vec::new(), Vec::new())
        };

    if com_ok {
        // SAFETY: paired with successful `CoInitializeEx` above.
        unsafe { CoUninitialize() };
    }
    (outputs, inputs)
}

fn enumerate_flow(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
    kind: AudioDeviceKind,
) -> Vec<AudioDeviceInfo> {
    // SAFETY: querying default audio endpoint ID for `flow`.
    let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
        .ok()
        .and_then(|dev| read_device_id(&dev));

    // SAFETY: enumerating all active audio endpoints for `flow`.
    let Ok(collection) = (unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) })
    else {
        return Vec::new();
    };
    // SAFETY: querying item count on valid `IMMDeviceCollection`.
    let count = unsafe { collection.GetCount() }.unwrap_or(0);
    let mut out = Vec::with_capacity(count as usize);

    for i in 0..count {
        // SAFETY: `i < count`.
        let Ok(dev) = (unsafe { collection.Item(i) }) else {
            continue;
        };
        let Some(id) = read_device_id(&dev) else {
            continue;
        };
        let name = read_device_friendly_name(&dev).unwrap_or_else(|| match kind {
            AudioDeviceKind::Output => format!("Audio Output {}", i + 1),
            AudioDeviceKind::Input => format!("Microphone {}", i + 1),
        });
        let is_default = default_id.as_deref() == Some(id.as_str());
        out.push(AudioDeviceInfo {
            id,
            name,
            kind,
            is_default,
        });
    }

    // Put system default device first for predictable cycling.
    out.sort_by_key(|d| !d.is_default);
    out
}

fn read_device_id(device: &IMMDevice) -> Option<String> {
    // SAFETY: `GetId` allocates a CoTaskMem null-terminated UTF-16 string.
    let pwstr = unsafe { device.GetId() }.ok()?;
    // SAFETY: `pwstr` is valid null-terminated UTF-16 allocated by `GetId`.
    let id = unsafe { pwstr.to_string() }.ok();
    // SAFETY: freeing CoTaskMem buffer returned by `GetId`.
    unsafe { CoTaskMemFree(Some(pwstr.0.cast())) };
    id.filter(|s| !s.is_empty())
}

fn read_device_friendly_name(device: &IMMDevice) -> Option<String> {
    // SAFETY: opening read-only property store on valid `IMMDevice`.
    let store = unsafe { device.OpenPropertyStore(STGM_READ) }.ok()?;
    // SAFETY: reading `PKEY_Device_FriendlyName` into owned `PROPVARIANT`.
    let prop = unsafe { store.GetValue(&PKEY_Device_FriendlyName) }.ok()?;
    // SAFETY: `PropVariantToStringAlloc` allocates a CoTaskMem UTF-16 string copy.
    let pwstr = unsafe { PropVariantToStringAlloc(&prop) }.ok()?;
    // SAFETY: reading null-terminated UTF-16 string.
    let name = unsafe { pwstr.to_string() }.ok();
    // SAFETY: freeing buffer allocated by `PropVariantToStringAlloc`.
    unsafe { CoTaskMemFree(Some(pwstr.0.cast())) };
    name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

#[derive(Debug, Clone)]
pub struct AudioSessionConfig {
    pub gains: Arc<AudioGainState>,
    pub mix_mode: AudioMixMode,
}

pub struct WindowsAudioSession {
    pub audio_config: AudioTrackConfig,
    pub active_tracks: Vec<TrackKind>,
    pub warning: Option<String>,
    rx: Receiver<EncodedPacket>,
    underruns: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

type AudioInitResult = Result<(AudioTrackConfig, Vec<TrackKind>, Option<String>), String>;

impl WindowsAudioSession {
    pub fn start(cfg: AudioSessionConfig, session_start: Instant) -> Result<Self, String> {
        let (pkt_tx, pkt_rx) = mpsc::sync_channel::<EncodedPacket>(256);
        let (init_tx, init_rx) = mpsc::channel::<AudioInitResult>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let underruns = Arc::new(AtomicU64::new(0));
        let underruns_bg = Arc::clone(&underruns);

        let worker = thread::spawn(move || {
            audio_worker_thread(cfg, session_start, pkt_tx, init_tx, stop_bg, underruns_bg);
        });

        match init_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok((audio_config, active_tracks, warning))) => Ok(Self {
                audio_config,
                active_tracks,
                warning,
                rx: pkt_rx,
                underruns,
                stop,
                worker: Some(worker),
            }),
            Ok(Err(e)) => {
                stop.store(true, Ordering::SeqCst);
                let _ = worker.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                let _ = worker.join();
                Err("Timed out initializing Windows WASAPI audio capture".into())
            }
        }
    }

    pub fn take_underruns(&self) -> u64 {
        self.underruns.swap(0, Ordering::Relaxed)
    }

    pub fn drain_packets(&self, out: &mut Vec<EncodedPacket>) {
        while let Ok(pkt) = self.rx.try_recv() {
            out.push(pkt);
        }
    }
}

impl Drop for WindowsAudioSession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SampleFormat {
    F32,
    I16,
    I24,
    I32,
}

struct WasapiCaptureStream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    sample_rate: u32,
    channels: u16,
    block_align: usize,
    sample_format: SampleFormat,
    /// Linear resampler state (src_pos in source frames relative to last_frame..current).
    resample_frac: f64,
    prev_frame: (f32, f32),
    has_prev: bool,
    failed: bool,
    fifo: AudioFifo,
}

impl WasapiCaptureStream {
    fn open(
        enumerator: &IMMDeviceEnumerator,
        flow: EDataFlow,
        device_id: Option<&str>,
        loopback: bool,
    ) -> Result<Self, String> {
        let device = open_endpoint(enumerator, flow, device_id)?;
        // SAFETY: activating `IAudioClient` on valid `IMMDevice`.
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("IAudioClient activate: {e}"))?;

        // SAFETY: querying WASAPI shared-mode mix format (caller owns CoTaskMem pointer).
        let mix_ptr = unsafe { client.GetMixFormat() }.map_err(|e| format!("GetMixFormat: {e}"))?;
        if mix_ptr.is_null() {
            return Err("WASAPI GetMixFormat returned null".into());
        }

        let (sample_rate, channels, block_align, sample_format) = parse_wave_format(mix_ptr);

        let stream_flags = if loopback {
            AUDCLNT_STREAMFLAGS_LOOPBACK
        } else {
            0
        };
        // SAFETY: initializing shared-mode WASAPI client with the device's own mix format.
        let init_res = unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                stream_flags,
                WASAPI_BUFFER_100NS,
                0,
                mix_ptr,
                None,
            )
        };
        // SAFETY: freeing `WAVEFORMATEX` returned by `GetMixFormat`.
        unsafe { CoTaskMemFree(Some(mix_ptr.cast())) };
        init_res.map_err(|e| format!("IAudioClient::Initialize: {e}"))?;

        // SAFETY: acquiring `IAudioCaptureClient` service from initialized `IAudioClient`.
        let capture: IAudioCaptureClient =
            unsafe { client.GetService() }.map_err(|e| format!("GetService(Capture): {e}"))?;

        // SAFETY: starting WASAPI capture stream.
        unsafe { client.Start() }.map_err(|e| format!("IAudioClient::Start: {e}"))?;

        Ok(Self {
            client,
            capture,
            sample_rate: sample_rate.max(8_000),
            channels: channels.max(1),
            block_align: block_align.max(2),
            sample_format,
            resample_frac: 0.0,
            prev_frame: (0.0, 0.0),
            has_prev: false,
            failed: false,
            fifo: AudioFifo::default(),
        })
    }

    fn drain_available(&mut self) {
        loop {
            // SAFETY: querying next WASAPI packet length.
            let next_frames = match unsafe { self.capture.GetNextPacketSize() } {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    if !self.failed {
                        self.failed = true;
                        diag::log(format!("audio device stopped working: {e}"));
                    }
                    break;
                }
            };

            let mut data_ptr: *mut u8 = ptr::null_mut();
            let mut num_frames = 0u32;
            let mut flags = 0u32;
            // SAFETY: borrowing next WASAPI audio packet buffer until `ReleaseBuffer`.
            if unsafe {
                self.capture
                    .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
            }
            .is_err()
            {
                break;
            }

            let frames = num_frames.min(next_frames) as usize;
            let is_silent =
                (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || data_ptr.is_null();

            if frames > 0 {
                if is_silent {
                    self.push_source_silence(frames);
                } else {
                    let byte_len = frames.saturating_mul(self.block_align);
                    // SAFETY: WASAPI guarantees `data_ptr` is valid for `frames * block_align` bytes until `ReleaseBuffer`.
                    let bytes = unsafe { std::slice::from_raw_parts(data_ptr, byte_len) };
                    self.push_source_bytes(bytes, frames);
                }
            }

            // SAFETY: releasing borrowed WASAPI packet buffer.
            let _ = unsafe { self.capture.ReleaseBuffer(num_frames) };
        }

        self.fifo.trim_overflow();
    }

    fn push_source_silence(&mut self, src_frames: usize) {
        if self.sample_rate == TARGET_SAMPLE_RATE {
            for _ in 0..src_frames {
                self.fifo.push((0.0, 0.0));
            }
            self.prev_frame = (0.0, 0.0);
            self.has_prev = true;
            return;
        }
        let step = self.sample_rate as f64 / TARGET_SAMPLE_RATE as f64;
        for _ in 0..src_frames {
            self.push_resampled_frame((0.0, 0.0), step);
        }
    }

    fn push_source_bytes(&mut self, bytes: &[u8], src_frames: usize) {
        let ch = self.channels as usize;
        let step = self.sample_rate as f64 / TARGET_SAMPLE_RATE as f64;
        let same_rate = self.sample_rate == TARGET_SAMPLE_RATE;

        for f in 0..src_frames {
            let base = f * self.block_align;
            let frame_bytes = &bytes[base..base + self.block_align];
            let stereo = decode_stereo_frame(frame_bytes, ch, self.sample_format);
            if same_rate {
                self.fifo.push(stereo);
                self.prev_frame = stereo;
                self.has_prev = true;
            } else {
                self.push_resampled_frame(stereo, step);
            }
        }
    }

    fn push_resampled_frame(&mut self, cur: (f32, f32), step: f64) {
        if !self.has_prev {
            self.prev_frame = cur;
            self.has_prev = true;
            self.resample_frac = step;
            self.fifo.push(cur);
            return;
        }
        // Each new source sample advances the source timeline by 1.0 unit from `prev_frame` (0.0) to `cur` (1.0).
        while self.resample_frac <= 1.0 {
            let t = self.resample_frac as f32;
            let l = self.prev_frame.0 + (cur.0 - self.prev_frame.0) * t;
            let r = self.prev_frame.1 + (cur.1 - self.prev_frame.1) * t;
            self.fifo.push((l, r));
            self.resample_frac += step;
        }
        self.resample_frac -= 1.0;
        self.prev_frame = cur;
    }
}

impl Drop for WasapiCaptureStream {
    fn drop(&mut self) {
        // SAFETY: stopping WASAPI capture client before releasing COM interfaces.
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

fn open_endpoint(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
    device_id: Option<&str>,
) -> Result<IMMDevice, String> {
    if let Some(id) = device_id
        && !id.is_empty()
    {
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is null-terminated UTF-16 for `IMMDeviceEnumerator::GetDevice`.
        if let Ok(dev) = unsafe { enumerator.GetDevice(PCWSTR(wide.as_ptr())) } {
            return Ok(dev);
        }
    }
    // SAFETY: fallback to system default audio endpoint for `flow`.
    unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
        .map_err(|e| format!("GetDefaultAudioEndpoint: {e}"))
}

fn parse_wave_format(mix_ptr: *const WAVEFORMATEX) -> (u32, u16, usize, SampleFormat) {
    // SAFETY: `mix_ptr` is valid `WAVEFORMATEX` returned by `IAudioClient::GetMixFormat`.
    let wf = unsafe { ptr::read_unaligned(mix_ptr) };
    let tag = wf.wFormatTag as u32;
    let channels = wf.nChannels;
    let sample_rate = wf.nSamplesPerSec;
    let block_align = wf.nBlockAlign as usize;
    let bits = wf.wBitsPerSample;

    let sample_format = if tag == WAVE_FORMAT_IEEE_FLOAT {
        SampleFormat::F32
    } else if tag == WAVE_FORMAT_PCM {
        match bits {
            16 => SampleFormat::I16,
            24 => SampleFormat::I24,
            32 => SampleFormat::I32,
            _ => SampleFormat::I16,
        }
    } else if tag == WAVE_FORMAT_EXTENSIBLE && wf.cbSize >= 22 {
        // SAFETY: `cbSize >= 22` guarantees `mix_ptr` is a full `WAVEFORMATEXTENSIBLE`.
        let ext = unsafe { ptr::read_unaligned(mix_ptr.cast::<WAVEFORMATEXTENSIBLE>()) };
        let sub: GUID = ext.SubFormat;
        if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
            SampleFormat::F32
        } else if sub == KSDATAFORMAT_SUBTYPE_PCM {
            match bits {
                16 => SampleFormat::I16,
                24 => SampleFormat::I24,
                32 => SampleFormat::I32,
                _ => SampleFormat::I16,
            }
        } else {
            SampleFormat::F32
        }
    } else {
        SampleFormat::F32
    };

    (sample_rate, channels, block_align, sample_format)
}

fn decode_stereo_frame(frame: &[u8], channels: usize, fmt: SampleFormat) -> (f32, f32) {
    let bps = match fmt {
        SampleFormat::I16 => 2,
        SampleFormat::I24 => 3,
        SampleFormat::I32 | SampleFormat::F32 => 4,
    };
    let read_ch = |ch_idx: usize| -> f32 {
        let off = ch_idx * bps;
        if off + bps > frame.len() {
            return 0.0;
        }
        match fmt {
            SampleFormat::F32 => {
                let v = f32::from_le_bytes([
                    frame[off],
                    frame[off + 1],
                    frame[off + 2],
                    frame[off + 3],
                ]);
                if v.is_finite() { v } else { 0.0 }
            }
            SampleFormat::I16 => {
                let v = i16::from_le_bytes([frame[off], frame[off + 1]]);
                v as f32 / 32768.0
            }
            SampleFormat::I24 => {
                let raw = (frame[off] as i32)
                    | ((frame[off + 1] as i32) << 8)
                    | ((frame[off + 2] as i8 as i32) << 16);
                raw as f32 / 8_388_608.0
            }
            SampleFormat::I32 => {
                let v = i32::from_le_bytes([
                    frame[off],
                    frame[off + 1],
                    frame[off + 2],
                    frame[off + 3],
                ]);
                v as f32 / 2_147_483_648.0
            }
        }
    };

    if channels == 1 {
        let mono = read_ch(0);
        (mono, mono)
    } else if channels == 2 {
        (read_ch(0), read_ch(1))
    } else {
        // Multichannel (e.g., 5.1 / 7.1): fold center + surrounds gently into stereo L/R.
        let mut l = read_ch(0);
        let mut r = read_ch(1);
        if channels >= 3 {
            let c = read_ch(2) * 0.707;
            l += c;
            r += c;
        }
        if channels >= 6 {
            l += read_ch(4) * 0.5;
            r += read_ch(5) * 0.5;
        }
        if channels >= 8 {
            l += read_ch(6) * 0.5;
            r += read_ch(7) * 0.5;
        }
        (l.clamp(-1.0, 1.0), r.clamp(-1.0, 1.0))
    }
}

struct MfAacEncoder {
    mft: IMFTransform,
    out_buf_min_size: u32,
    mft_provides_samples: bool,
    audio_specific_config: Vec<u8>,
}

impl MfAacEncoder {
    fn new() -> Result<Self, String> {
        let out_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Audio,
            guidSubtype: MFAudioFormat_AAC,
        };
        let mut activates_ptr: *mut Option<IMFActivate> = ptr::null_mut();
        let mut count = 0u32;

        // SAFETY: enumerating local/sync Media Foundation AAC audio encoders.
        unsafe {
            MFTEnumEx(
                MFT_CATEGORY_AUDIO_ENCODER,
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                None,
                Some(&out_info),
                &mut activates_ptr,
                &mut count,
            )
        }
        .map_err(|e| format!("MFTEnumEx(AAC): {e}"))?;

        if activates_ptr.is_null() || count == 0 {
            return Err("Windows Media Foundation AAC encoder unavailable".into());
        }

        // SAFETY: taking ownership of returned `IMFActivate` pointers.
        let slice = unsafe { std::slice::from_raw_parts_mut(activates_ptr, count as usize) };
        let mut activates = Vec::with_capacity(count as usize);
        for slot in slice.iter_mut() {
            if let Some(act) = slot.take() {
                activates.push(act);
            }
        }
        // SAFETY: freeing CoTaskMem array returned by `MFTEnumEx`.
        unsafe { CoTaskMemFree(Some(activates_ptr.cast())) };

        let mut last_err = "Failed to configure Windows AAC encoder".to_string();
        for act in activates {
            match Self::configure_from_activate(&act) {
                Ok(enc) => return Ok(enc),
                Err(e) => last_err = e,
            }
        }
        Err(last_err)
    }

    fn configure_from_activate(activate: &IMFActivate) -> Result<Self, String> {
        // SAFETY: activating AAC encoder MFT COM object.
        let mft: IMFTransform =
            unsafe { activate.ActivateObject() }.map_err(|e| format!("AAC ActivateObject: {e}"))?;

        let in_type = build_pcm_input_type()?;
        let out_type = build_aac_output_type()?;

        // Microsoft's AAC MFT accepts SetOutputType -> SetInputType; fall back to SetInputType -> SetOutputType if needed.
        let configured = unsafe { mft.SetOutputType(0, &out_type, 0) }
            .and_then(|()| unsafe { mft.SetInputType(0, &in_type, 0) })
            .or_else(|_| {
                unsafe { mft.SetInputType(0, &in_type, 0) }
                    .and_then(|()| unsafe { mft.SetOutputType(0, &out_type, 0) })
            });
        configured.map_err(|e| format!("AAC MFT type negotiation: {e}"))?;

        // Extract AudioSpecificConfig from MF_MT_USER_DATA (skips 12-byte HEAACWAVEINFO prefix).
        let audio_specific_config = unsafe { mft.GetOutputCurrentType(0) }
            .ok()
            .and_then(|mt| extract_aac_asc(&mt))
            .unwrap_or_else(|| vec![0x11, 0x90]);

        // SAFETY: standard MF streaming lifecycle messages.
        unsafe {
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }

        // SAFETY: querying output buffer requirements.
        let out_info = unsafe { mft.GetOutputStreamInfo(0) }.unwrap_or_default();
        let mft_provides_samples = (out_info.dwFlags
            & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                as u32)
            != 0;
        let out_buf_min_size = out_info.cbSize.max(4096);

        Ok(Self {
            mft,
            out_buf_min_size,
            mft_provides_samples,
            audio_specific_config,
        })
    }

    fn audio_track_config(&self) -> AudioTrackConfig {
        AudioTrackConfig {
            codec: AudioCodec::AacLc,
            sample_rate: TARGET_SAMPLE_RATE,
            channels: TARGET_CHANNELS,
            config: self.audio_specific_config.clone(),
        }
    }

    fn encode_frame(
        &mut self,
        pcm_stereo_i16: &[i16; AAC_FRAME_SAMPLES * 2],
        pts_us: u64,
        track: TrackKind,
        out_packets: &mut Vec<EncodedPacket>,
    ) {
        let byte_len = (pcm_stereo_i16.len() * 2) as u32;
        // SAFETY: creating MF memory buffer for 1024 stereo i16 samples (4096 bytes).
        let Ok(buf) = (unsafe { MFCreateMemoryBuffer(byte_len) }) else {
            return;
        };
        let mut dst_ptr: *mut u8 = ptr::null_mut();
        // SAFETY: locking memory buffer, writing little-endian i16 PCM bytes, unlocking.
        let copy_ok = unsafe {
            if buf.Lock(&mut dst_ptr, None, None).is_ok() && !dst_ptr.is_null() {
                let dst = std::slice::from_raw_parts_mut(dst_ptr, byte_len as usize);
                for (i, &sample) in pcm_stereo_i16.iter().enumerate() {
                    let bytes = sample.to_le_bytes();
                    dst[i * 2] = bytes[0];
                    dst[i * 2 + 1] = bytes[1];
                }
                let _ = buf.Unlock();
                buf.SetCurrentLength(byte_len).is_ok()
            } else {
                false
            }
        };
        if !copy_ok {
            return;
        }

        // SAFETY: wrapping buffer in `IMFSample` with 100-ns timestamps.
        let Ok(sample) = (unsafe { MFCreateSample() }) else {
            return;
        };
        let pts_100ns = (pts_us as i64).saturating_mul(10);
        // SAFETY: attaching owned memory buffer and timestamps to the freshly created sample.
        unsafe {
            if sample.AddBuffer(&buf).is_err() {
                return;
            }
            let _ = sample.SetSampleTime(pts_100ns);
            let _ = sample.SetSampleDuration(AAC_FRAME_DURATION_100NS);
        }

        // SAFETY: submitting PCM sample to AAC MFT.
        if unsafe { self.mft.ProcessInput(0, &sample, 0) }.is_err() {
            return;
        }

        self.drain_output(pts_us, track, out_packets);
    }

    fn drain_output(
        &mut self,
        fallback_pts_us: u64,
        track: TrackKind,
        out_packets: &mut Vec<EncodedPacket>,
    ) {
        for _ in 0..8 {
            let allocated_sample = if self.mft_provides_samples {
                None
            } else {
                // SAFETY: allocating output sample/buffer required by Microsoft AAC MFT.
                let Ok(s) = (unsafe { MFCreateSample() }) else {
                    break;
                };
                let Ok(b): Result<IMFMediaBuffer, _> =
                    (unsafe { MFCreateMemoryBuffer(self.out_buf_min_size) })
                else {
                    break;
                };
                if unsafe { s.AddBuffer(&b) }.is_err() {
                    break;
                }
                Some(s)
            };

            let mut out_buf = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(allocated_sample),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            // SAFETY: pulling encoded AAC access unit from MFT.
            let hr = unsafe { self.mft.ProcessOutput(0, &mut out_buf, &mut status) };

            // SAFETY: reclaiming owned COM pointers from `ManuallyDrop` fields.
            let sample_opt = unsafe { std::mem::ManuallyDrop::take(&mut out_buf[0].pSample) };
            let _events_opt = unsafe { std::mem::ManuallyDrop::take(&mut out_buf[0].pEvents) };

            match hr {
                Ok(()) => {
                    if let Some(sample) = sample_opt
                        && let Some(bytes) = extract_sample_bytes(&sample)
                        && !bytes.is_empty()
                    {
                        // SAFETY: reading encoded timestamp from output sample.
                        let sample_pts_us = unsafe { sample.GetSampleTime() }
                            .map(|t| (t.max(0) / 10) as u64)
                            .unwrap_or(fallback_pts_us);
                        out_packets.push(EncodedPacket {
                            track,
                            pts_us: sample_pts_us,
                            dts_us: sample_pts_us,
                            duration_us: AAC_FRAME_DURATION_US,
                            is_keyframe: true,
                            data: bytes.into(),
                        });
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    if let Ok(mt) = unsafe { self.mft.GetOutputAvailableType(0, 0) } {
                        let _ = unsafe { self.mft.SetOutputType(0, &mt, 0) };
                    }
                }
                Err(_) => break,
            }
        }
    }
}

impl Drop for MfAacEncoder {
    fn drop(&mut self) {
        // SAFETY: notifying AAC MFT of stream end prior to COM release.
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
    }
}

fn build_pcm_input_type() -> Result<IMFMediaType, String> {
    // SAFETY: creating MF PCM audio input type (48 kHz, 2ch, 16-bit).
    let mt = unsafe { MFCreateMediaType() }.map_err(|e| format!("MFCreateMediaType(pcm): {e}"))?;
    unsafe {
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(|e| format!("PCM major: {e}"))?;
        mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
            .map_err(|e| format!("PCM subtype: {e}"))?;
        mt.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, TARGET_CHANNELS as u32)
            .map_err(|e| format!("PCM ch: {e}"))?;
        mt.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, TARGET_SAMPLE_RATE)
            .map_err(|e| format!("PCM rate: {e}"))?;
        mt.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
            .map_err(|e| format!("PCM bits: {e}"))?;
        mt.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, (TARGET_CHANNELS as u32) * 2)
            .map_err(|e| format!("PCM align: {e}"))?;
        mt.SetUINT32(
            &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            TARGET_SAMPLE_RATE * (TARGET_CHANNELS as u32) * 2,
        )
        .map_err(|e| format!("PCM avg bps: {e}"))?;
    }
    Ok(mt)
}

fn build_aac_output_type() -> Result<IMFMediaType, String> {
    // SAFETY: creating MF AAC-LC raw-payload output type (48 kHz, 2ch, 192 kbps).
    let mt = unsafe { MFCreateMediaType() }.map_err(|e| format!("MFCreateMediaType(aac): {e}"))?;
    unsafe {
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(|e| format!("AAC major: {e}"))?;
        mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)
            .map_err(|e| format!("AAC subtype: {e}"))?;
        mt.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, TARGET_CHANNELS as u32)
            .map_err(|e| format!("AAC ch: {e}"))?;
        mt.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, TARGET_SAMPLE_RATE)
            .map_err(|e| format!("AAC rate: {e}"))?;
        mt.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
            .map_err(|e| format!("AAC bits: {e}"))?;
        mt.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AAC_BITRATE_BYTES_PER_SEC)
            .map_err(|e| format!("AAC avg bps: {e}"))?;
        mt.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)
            .map_err(|e| format!("AAC payload type: {e}"))?;
        let _ = mt.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29);
    }
    Ok(mt)
}

fn extract_aac_asc(mt: &IMFMediaType) -> Option<Vec<u8>> {
    // SAFETY: querying `MF_MT_USER_DATA` blob length on valid `IMFMediaType`.
    let len = unsafe { mt.GetBlobSize(&MF_MT_USER_DATA) }.ok()? as usize;
    if len <= 12 {
        return None;
    }
    let mut blob = vec![0u8; len];
    // SAFETY: `blob` has exact length `len`.
    unsafe { mt.GetBlob(&MF_MT_USER_DATA, &mut blob, None) }.ok()?;
    let asc = blob[12..].to_vec();
    if asc.is_empty() { None } else { Some(asc) }
}

fn extract_sample_bytes(sample: &IMFSample) -> Option<Vec<u8>> {
    // SAFETY: flattening sample buffers into contiguous memory buffer.
    let buf = unsafe { sample.ConvertToContiguousBuffer() }.ok()?;
    let mut ptr: *mut u8 = ptr::null_mut();
    let mut cur_len = 0u32;
    // SAFETY: locking contiguous buffer to copy encoded AAC payload.
    unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }.ok()?;
    let bytes = if ptr.is_null() || cur_len == 0 {
        Vec::new()
    } else {
        // SAFETY: `ptr` is valid for `cur_len` bytes until `Unlock`.
        unsafe { std::slice::from_raw_parts(ptr, cur_len as usize) }.to_vec()
    };
    // SAFETY: always unlock buffer after copying.
    let _ = unsafe { buf.Unlock() };
    Some(bytes)
}

struct SendStream(WasapiCaptureStream);

// SAFETY: the WASAPI interfaces are created and used only on threads of the multithreaded COM
// apartment, where interface pointers may move between threads.
unsafe impl Send for SendStream {}

/// One recorded sound source. Its device is only open while the source is switched on.
struct Source {
    flow: EDataFlow,
    label: &'static str,
    choice: SourceChoice,
    stream: Option<WasapiCaptureStream>,
    opening: Option<Receiver<Result<SendStream, String>>>,
    retry_at: Option<Instant>,
    warned: bool,
    gain: f32,
    block: [(f32, f32); AAC_FRAME_SAMPLES],
}

impl Source {
    fn new(flow: EDataFlow, label: &'static str, choice: SourceChoice) -> Self {
        Self {
            flow,
            label,
            choice,
            stream: None,
            opening: None,
            retry_at: None,
            warned: false,
            gain: 0.0,
            block: [(0.0, 0.0); AAC_FRAME_SAMPLES],
        }
    }

    fn open_now(&mut self, enumerator: &IMMDeviceEnumerator) -> Option<String> {
        if !self.choice.enabled {
            return None;
        }
        let device = self.choice.device_id.as_deref();
        match WasapiCaptureStream::open(enumerator, self.flow, device, self.flow == eRender) {
            Ok(stream) => {
                self.stream = Some(stream);
                None
            }
            Err(e) => {
                self.warned = true;
                self.retry_at = Some(Instant::now() + REOPEN_INTERVAL);
                Some(format!("{} isn't being recorded ({e})", self.label))
            }
        }
    }

    /// Opens the device on a helper thread, since some headsets take over a second.
    fn open_in_background(&mut self) {
        let (tx, rx) = mpsc::channel();
        let flow = self.flow;
        let device_id = self.choice.device_id.clone();
        self.retry_at = None;
        self.opening = Some(rx);
        thread::spawn(move || {
            // SAFETY: joins the multithreaded apartment; balanced below when it succeeded.
            let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            // SAFETY: creating the standard device enumerator in this apartment.
            let result = unsafe {
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
            }
            .map_err(|e| format!("MMDeviceEnumerator: {e}"))
            .and_then(|enumerator| {
                WasapiCaptureStream::open(&enumerator, flow, device_id.as_deref(), flow == eRender)
            });
            let _ = tx.send(result.map(SendStream));
            if com_ok {
                // SAFETY: paired with the successful `CoInitializeEx` above.
                unsafe { CoUninitialize() };
            }
        });
    }

    fn choose(&mut self, choice: SourceChoice) {
        if self.choice.device_id != choice.device_id {
            self.stream = None;
        }
        if self.choice != choice {
            self.opening = None;
            self.retry_at = None;
            self.warned = false;
        }
        self.choice = choice;
    }

    /// Collects new samples and opens, reopens or closes the device as needed.
    fn service(&mut self, gains: &AudioGainState) {
        match self.opening.as_ref().map(Receiver::try_recv) {
            Some(Ok(Ok(SendStream(stream)))) => {
                self.opening = None;
                self.warned = false;
                self.stream = Some(stream);
            }
            Some(Ok(Err(e))) => {
                self.opening = None;
                self.fail(gains, &e);
            }
            Some(Err(TryRecvError::Disconnected)) => {
                self.opening = None;
                self.fail(gains, "the device did not open");
            }
            Some(Err(TryRecvError::Empty)) | None => {}
        }
        if let Some(stream) = self.stream.as_mut() {
            stream.drain_available();
            if stream.failed {
                self.stream = None;
                self.fail(gains, "the device stopped working");
            }
        }
        let due = self.retry_at.is_none_or(|at| Instant::now() >= at);
        if self.choice.enabled && self.stream.is_none() && self.opening.is_none() && due {
            self.open_in_background();
        }
    }

    fn fail(&mut self, gains: &AudioGainState, reason: &str) {
        self.retry_at = Some(Instant::now() + REOPEN_INTERVAL);
        if !self.warned {
            self.warned = true;
            let text = format!("{} isn't being recorded ({reason})", self.label);
            diag::log(&text);
            gains.set_warning(text);
        }
    }

    /// Reads the next block with volume applied, fading out before a muted device is closed.
    /// Returns the loudest sample.
    fn next_block(&mut self, volume: f32) -> f32 {
        let target = if self.choice.enabled { volume } else { 0.0 };
        let Some(stream) = self.stream.as_mut() else {
            self.gain = target;
            self.block.fill((0.0, 0.0));
            return 0.0;
        };
        stream.fifo.pop_block(&mut self.block);
        let mut peak = 0.0f32;
        for (i, frame) in self.block.iter_mut().enumerate() {
            let gain = ramp_gain(self.gain, target, i, AAC_FRAME_SAMPLES);
            frame.0 *= gain;
            frame.1 *= gain;
            peak = peak.max(frame.0.abs()).max(frame.1.abs());
        }
        self.gain = target;
        if !self.choice.enabled {
            self.stream = None;
        }
        peak
    }

    fn take_underruns(&mut self) -> u64 {
        self.stream.as_mut().map_or(0, |s| s.fifo.take_underruns())
    }

    fn reset(&mut self) {
        if let Some(stream) = self.stream.as_mut() {
            stream.fifo.reset();
        }
    }
}

fn to_pcm(block: impl Iterator<Item = (f32, f32)>, pcm: &mut [i16]) {
    for (out, (l, r)) in pcm.as_chunks_mut::<2>().0.iter_mut().zip(block) {
        *out = [soft_limit_f32_to_i16(l), soft_limit_f32_to_i16(r)];
    }
}

fn audio_worker_thread(
    cfg: AudioSessionConfig,
    session_start: Instant,
    pkt_tx: SyncSender<EncodedPacket>,
    init_tx: Sender<AudioInitResult>,
    stop: Arc<AtomicBool>,
    underruns: Arc<AtomicU64>,
) {
    let _mmcss = crate::win_sched::MmcssGuard::new(w!("Audio"));
    // SAFETY: initialize COM & MF on audio worker thread.
    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let mf_ok = unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.is_ok();
    if !mf_ok {
        let _ = init_tx.send(Err("MFStartup failed on audio thread".into()));
        if com_ok {
            // SAFETY: balanced with `CoInitializeEx`.
            unsafe { CoUninitialize() };
        }
        return;
    }

    // SAFETY: creating Windows MMDeviceEnumerator.
    let enumerator = match unsafe {
        CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
    } {
        Ok(e) => e,
        Err(e) => {
            let _ = init_tx.send(Err(format!("MMDeviceEnumerator: {e}")));
            // SAFETY: paired with `MFStartup` / `CoInitializeEx`.
            unsafe {
                let _ = MFShutdown();
                if com_ok {
                    CoUninitialize();
                }
            }
            return;
        }
    };

    let mut warnings: Vec<String> = Vec::new();
    let mut generation = cfg.gains.generation();
    let sources = cfg.gains.sources();
    let mut desktop = Source::new(eRender, "Desktop sound", sources.desktop);
    let mut mic = Source::new(eCapture, "Your mic", sources.mic);
    warnings.extend(desktop.open_now(&enumerator));
    warnings.extend(mic.open_now(&enumerator));

    let mut primary_enc = match MfAacEncoder::new() {
        Ok(enc) => enc,
        Err(e) => {
            let _ = init_tx.send(Err(e));
            drop(desktop);
            drop(mic);
            // SAFETY: paired with `MFStartup` / `CoInitializeEx`.
            unsafe {
                let _ = MFShutdown();
                if com_ok {
                    CoUninitialize();
                }
            }
            return;
        }
    };

    let mut secondary_enc = if cfg.mix_mode == AudioMixMode::DualTrack {
        match MfAacEncoder::new() {
            Ok(enc) => Some(enc),
            Err(e) => {
                warnings.push(format!("Recording one mixed track ({e})"));
                None
            }
        }
    } else {
        None
    };

    let mut active_tracks = vec![TrackKind::AudioDesktop];
    if secondary_enc.is_some() {
        active_tracks.push(TrackKind::AudioMic);
    }

    let track_cfg = primary_enc.audio_track_config();
    let warning = if warnings.is_empty() {
        None
    } else {
        Some(warnings.join(" · "))
    };
    let _ = init_tx.send(Ok((track_cfg, active_tracks, warning)));

    let mut encoded_frames: u64 = 0;

    let mut pcm_a = [0i16; AAC_FRAME_SAMPLES * 2];
    let mut pcm_b = [0i16; AAC_FRAME_SAMPLES * 2];
    let mut encoded_batch = Vec::with_capacity(8);

    while !stop.load(Ordering::Relaxed) {
        if cfg.gains.generation() != generation {
            generation = cfg.gains.generation();
            let sources = cfg.gains.sources();
            desktop.choose(sources.desktop);
            mic.choose(sources.mic);
        }
        desktop.service(&cfg.gains);
        mic.service(&cfg.gains);

        let elapsed_ns = session_start.elapsed().as_nanos();
        let target_frames = ((elapsed_ns * TARGET_SAMPLE_RATE as u128) / 1_000_000_000u128) as u64;
        let target_frames = target_frames.saturating_sub(CUSHION_FRAMES as u64);
        // If wall-clock jumped ahead (e.g. system pause/sleep), snap forward instead of
        // bursting hours of silence into the encoder and channel.
        let max_lag_frames = (TARGET_SAMPLE_RATE as u64) * 2;
        if target_frames > encoded_frames.saturating_add(max_lag_frames) {
            diag::log("audio jumped ahead after a pause of over 2 s");
            encoded_frames = target_frames;
            desktop.reset();
            mic.reset();
        }

        let mut produced = 0u32;
        while encoded_frames + AAC_FRAME_SAMPLES as u64 <= target_frames && produced < 6 {
            let pts_us = (encoded_frames * 1_000_000) / TARGET_SAMPLE_RATE as u64;
            encoded_frames += AAC_FRAME_SAMPLES as u64;
            produced += 1;

            let desktop_peak = desktop.next_block(cfg.gains.desktop_gain());
            let mic_peak = mic.next_block(cfg.gains.mic_gain());
            cfg.gains.report_peaks(desktop_peak, mic_peak);

            encoded_batch.clear();
            if let Some(secondary) = secondary_enc.as_mut() {
                to_pcm(desktop.block.iter().copied(), &mut pcm_a);
                to_pcm(mic.block.iter().copied(), &mut pcm_b);
                primary_enc.encode_frame(
                    &pcm_a,
                    pts_us,
                    TrackKind::AudioDesktop,
                    &mut encoded_batch,
                );
                secondary.encode_frame(&pcm_b, pts_us, TrackKind::AudioMic, &mut encoded_batch);
            } else {
                let mixed = desktop
                    .block
                    .iter()
                    .zip(&mic.block)
                    .map(|(d, m)| (d.0 + m.0, d.1 + m.1));
                to_pcm(mixed, &mut pcm_a);
                primary_enc.encode_frame(
                    &pcm_a,
                    pts_us,
                    TrackKind::AudioDesktop,
                    &mut encoded_batch,
                );
            }

            for pkt in encoded_batch.drain(..) {
                match pkt_tx.try_send(pkt) {
                    Ok(()) | Err(TrySendError::Full(_)) => {}
                    Err(TrySendError::Disconnected(_)) => {
                        stop.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
        }

        underruns.fetch_add(
            desktop.take_underruns() + mic.take_underruns(),
            Ordering::Relaxed,
        );
        thread::sleep(Duration::from_millis(8));
    }

    drop(secondary_enc);
    drop(primary_enc);
    drop(mic);
    drop(desktop);

    // SAFETY: paired with `MFStartup` and `CoInitializeEx` above.
    unsafe {
        let _ = MFShutdown();
        if com_ok {
            CoUninitialize();
        }
    }
}
