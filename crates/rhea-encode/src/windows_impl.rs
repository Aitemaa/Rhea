//! Windows 10/11 multi-GPU hardware probe and zero-copy DXGI + D3D11 + Media Foundation MFT pipeline
//! supporting NVIDIA (NVENC), AMD (VCN/AMF), and Intel Arc / QuickSync (QSV).

use std::collections::VecDeque;
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::pacing::{FrameClock, SlotChoice, SlotTracker};

use rhea_core::diag::{self, Stage};
use rhea_core::health::{CaptureWindow, Finding, StageTimes};
use rhea_core::{
    DisplayInfo, EncodeBackend, EncodedPacket, GpuAdapter, GpuVendor, HardwareEncoderInfo,
    ProbeReport, Resolution, Thumbnail, TrackKind, VideoCodec,
};
use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_VIDEO_ENCODER, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION,
    D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11Multithread, ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoContext1, ID3D11VideoDevice,
    ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_DEVICE_HUNG,
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_DRIVER_INTERNAL_ERROR,
    DXGI_ERROR_INVALID_CALL, DXGI_ERROR_SESSION_DISCONNECTED, DXGI_ERROR_UNSUPPORTED,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_ERROR_WAS_STILL_DRAWING, DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter,
    IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonMaxBitRate, CODECAPI_AVEncCommonMeanBitRate,
    CODECAPI_AVEncCommonQualityVsSpeed, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize, CODECAPI_AVLowLatencyMode,
    ICodecAPI, IMFActivate, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaEventGenerator,
    IMFMediaType, IMFSample, IMFTransform, METransformHaveOutput, METransformNeedInput,
    MF_E_NO_EVENTS_AVAILABLE, MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_EVENT_FLAG_NO_WAIT, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG_SEQUENCE_HEADER,
    MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION,
    MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX, MF_SA_D3D11_AWARE,
    MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION, MFCreateDXGIDeviceManager,
    MFCreateDXGISurfaceBuffer, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFMediaType_Video, MFNominalRange_16_235, MFSTARTUP_LITE, MFSampleExtension_CleanPoint,
    MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_HARDWARE_VENDOR_ID_Attribute,
    MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_HEVC,
    MFVideoFormat_NV12, MFVideoInterlace_Progressive, MFVideoPrimaries_BT709, MFVideoTransFunc_709,
    MFVideoTransferMatrix_BT709, eAVEncCommonRateControlMode_PeakConstrainedVBR,
    eAVEncH264VProfile_Main, eAVEncH265VProfile_Main_420_8,
};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, HRESULT, Interface, PCWSTR};

const NV12_POOL_LEN: usize = 4;
const NV12_POOL_MAX: usize = 12;
const MAX_PENDING_FRAMES: usize = 30;
const ENCODER_STALL_TIMEOUT: Duration = Duration::from_secs(2);
const ENCODER_POLL_INTERVAL: Duration = Duration::from_millis(2);
const FIRST_FRAME_WAIT_MS: u32 = 33;
const MAX_CONSECUTIVE_DUPL_FAILURES: u32 = 20;
const MAX_PTS_JUMP_100NS: i64 = 50_000_000; // 5 seconds
const PREVIEW_INTERVAL: Duration = Duration::from_secs(2);
const QUALITY_PRESET_MAX_PIXEL_RATE: u64 = 2560 * 1440 * 60;

/// Categorized capture/encode step failure so the worker can back off on transient
/// desktop-duplication interruptions (lock screen, UAC, fullscreen transition) and
/// perform a full D3D11 + DXGI + MFT rebuild on device removal/reset or encoder stall.
#[derive(Debug)]
pub enum CaptureStepError {
    Transient(String),
    NeedsRebuild(String),
}

fn is_fatal_dxgi_code(code: HRESULT) -> bool {
    code == DXGI_ERROR_DEVICE_REMOVED
        || code == DXGI_ERROR_DEVICE_RESET
        || code == DXGI_ERROR_DEVICE_HUNG
        || code == DXGI_ERROR_DRIVER_INTERNAL_ERROR
        || code == DXGI_ERROR_SESSION_DISCONNECTED
        || code == DXGI_ERROR_INVALID_CALL
        || code == DXGI_ERROR_UNSUPPORTED
}

/// RAII guard balancing `CoInitializeEx` + `MFStartup` strictly AFTER all COM/MF/D3D11
/// fields on `WindowsCaptureSession` have been dropped.
struct MfComGuard {
    com_ok: bool,
}

impl MfComGuard {
    fn init() -> Result<Self, String> {
        // SAFETY: initialize COM on capture thread; balanced in `Drop` only if succeeded.
        let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        // SAFETY: `MFStartup` is ref-counted by Windows and balanced in `Drop`.
        if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) } {
            if com_ok {
                // SAFETY: paired with successful `CoInitializeEx` above.
                unsafe { CoUninitialize() };
            }
            return Err(format!("MFStartup failed: {e}"));
        }
        Ok(Self { com_ok })
    }
}

impl Drop for MfComGuard {
    fn drop(&mut self) {
        // SAFETY: declared as the final field of `WindowsCaptureSession` so every COM/MF/D3D11
        // interface is released before `MFShutdown` and `CoUninitialize` run.
        unsafe {
            let _ = MFShutdown();
            if self.com_ok {
                CoUninitialize();
            }
        }
    }
}

/// Raises the process timer resolution to 1 ms so frame-pacing waits and sleeps are not
/// rounded up to the 15.6 ms default tick.
struct TimerResolutionGuard {
    active: bool,
}

impl TimerResolutionGuard {
    fn new() -> Self {
        // SAFETY: plain winmm call; balanced in `Drop` only when it succeeded.
        let active = unsafe { timeBeginPeriod(1) } == 0;
        Self { active }
    }
}

impl Drop for TimerResolutionGuard {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: paired with the successful `timeBeginPeriod(1)` above.
            unsafe {
                timeEndPeriod(1);
            }
        }
    }
}

fn decode_utf16_z(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn luid_to_id(luid: LUID) -> String {
    format!("luid-{:08x}{:08x}", luid.HighPart as u32, luid.LowPart)
}

fn pack_u64_pair(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

pub fn probe_windows() -> ProbeReport {
    let mut report = ProbeReport {
        platform: "windows-x64".into(),
        ..ProbeReport::default()
    };

    // SAFETY: Initializing COM for this thread; balanced with `CoUninitialize` below if succeeded.
    let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let com_ok = com_hr.is_ok();

    // 1. Enumerate all DXGI hardware adapters (NVIDIA, AMD, Intel Arc/iGPU) & attached outputs.
    // SAFETY: `CreateDXGIFactory1` is a standard DXGI entrypoint.
    if let Ok(factory) = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
        let mut idx = 0u32;
        loop {
            // SAFETY: enumerating DXGI adapters sequentially until `DXGI_ERROR_NOT_FOUND`.
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(idx) }) else {
                break;
            };
            idx += 1;

            // SAFETY: `GetDesc1` writes adapter metadata into a valid local struct.
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                continue;
            };
            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }

            let adapter_id = luid_to_id(desc.AdapterLuid);
            let name = decode_utf16_z(&desc.Description);
            let vendor = GpuVendor::from_pci_id(desc.VendorId);

            let mut out_idx = 0u32;
            let mut has_display = false;
            loop {
                // SAFETY: enumerating attached outputs on this adapter.
                let Ok(output) = (unsafe { adapter.EnumOutputs(out_idx) }) else {
                    break;
                };
                out_idx += 1;
                // SAFETY: `GetDesc` populates monitor rect and device name.
                if let Ok(odesc) = unsafe { output.GetDesc() } {
                    has_display = true;
                    let rect = odesc.DesktopCoordinates;
                    let width = (rect.right - rect.left).max(1) as u32;
                    let height = (rect.bottom - rect.top).max(1) as u32;
                    let dev_name = decode_utf16_z(&odesc.DeviceName);
                    let primary = rect.left == 0 && rect.top == 0;
                    report.displays.push(DisplayInfo {
                        id: dev_name.clone(),
                        name: dev_name
                            .trim_start_matches(r"\\.\")
                            .replace("DISPLAY", "Display "),
                        width,
                        height,
                        refresh_hz: refresh_rate(&odesc.DeviceName).unwrap_or(60),
                        primary,
                        adapter_id: Some(adapter_id.clone()),
                    });
                }
            }

            report.adapters.push(GpuAdapter {
                id: adapter_id,
                name,
                vendor,
                vendor_id: desc.VendorId,
                device_id: desc.DeviceId,
                vram_mb: (desc.DedicatedVideoMemory as u64) / (1024 * 1024),
                driver: vendor.engine_brand().into(),
                drm_render_node: None,
                has_display_output: has_display,
            });
        }
    } else {
        report
            .notes
            .push("DXGI factory unavailable (headless session).".into());
    }

    // 2. Enumerate Hardware Video Encoder MFTs across NVIDIA, AMD, and Intel Arc/QSV.
    // SAFETY: `MFStartup` initializes Media Foundation; matched with `MFShutdown`.
    let mf_ok = unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.is_ok();
    if mf_ok {
        for (codec, subtype) in [
            (VideoCodec::H264, MFVideoFormat_H264),
            (VideoCodec::Hevc, MFVideoFormat_HEVC),
            (VideoCodec::Av1, MFVideoFormat_AV1),
        ] {
            enumerate_hw_mfts(&mut report, codec, subtype);
        }
        // SAFETY: paired with successful `MFStartup`.
        let _ = unsafe { MFShutdown() };
    } else {
        report
            .notes
            .push("Media Foundation unavailable on this Windows image.".into());
    }

    // 3. Enumerate active WASAPI audio outputs (loopback) and microphone inputs.
    let (audio_outputs, audio_inputs) = crate::win_audio::enumerate_windows_audio_devices();
    report.audio_outputs = audio_outputs;
    report.audio_inputs = audio_inputs;

    if com_ok {
        // SAFETY: paired with successful `CoInitializeEx`.
        unsafe { CoUninitialize() };
    }

    report
}

fn enumerate_hw_mfts(report: &mut ProbeReport, codec: VideoCodec, subtype: GUID) {
    let out_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let mut activates_ptr: *mut Option<IMFActivate> = ptr::null_mut();
    let mut count = 0u32;

    // SAFETY: `MFTEnumEx` allocates an array of COM interface pointers via CoTaskMem.
    let hr = unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(&out_info),
            &mut activates_ptr,
            &mut count,
        )
    };
    if hr.is_err() || activates_ptr.is_null() {
        return;
    }

    // SAFETY: `activates_ptr` points to `count` `Option<IMFActivate>` slots owned by us.
    let slice = unsafe { std::slice::from_raw_parts_mut(activates_ptr, count as usize) };
    for slot in slice.iter_mut() {
        let Some(activate) = slot.take() else {
            continue;
        };
        let friendly = read_mft_string_attr(&activate, &MFT_FRIENDLY_NAME_Attribute)
            .unwrap_or_else(|| format!("Hardware {} MFT", codec.label()));
        let vendor = detect_activate_vendor(&activate, &friendly);
        let matched_adapter_id = report
            .adapters
            .iter()
            .find(|a| a.vendor == vendor)
            .map(|a| a.id.clone());

        report.encoders.push(HardwareEncoderInfo {
            name: friendly,
            vendor,
            backend: EncodeBackend::MediaFoundationMft,
            codec,
            adapter_id: matched_adapter_id,
            zero_copy_capable: true,
            low_power: vendor == GpuVendor::Intel,
        });
    }

    // SAFETY: array buffer was allocated by `MFTEnumEx` with `CoTaskMemAlloc`.
    unsafe { CoTaskMemFree(Some(activates_ptr.cast())) };
}

fn read_mft_string_attr(activate: &IMFActivate, key: &GUID) -> Option<String> {
    // SAFETY: querying string attribute length on valid `IMFActivate`.
    let len = unsafe { activate.GetStringLength(key) }.ok()?;
    let mut buf = vec![0u16; (len as usize) + 1];
    // SAFETY: `buf` has length `len + 1`.
    unsafe { activate.GetString(key, &mut buf, None) }.ok()?;
    Some(decode_utf16_z(&buf))
}

fn detect_activate_vendor(activate: &IMFActivate, friendly_name: &str) -> GpuVendor {
    if let Some(ven) = read_mft_string_attr(activate, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute) {
        let upper = ven.to_ascii_uppercase();
        if upper.contains("10DE") {
            return GpuVendor::Nvidia;
        }
        if upper.contains("1002") || upper.contains("1022") {
            return GpuVendor::Amd;
        }
        if upper.contains("8086") {
            return GpuVendor::Intel;
        }
    }
    GpuVendor::from_name_hint(friendly_name)
}

/// Copies a frame back to the CPU now and then, without ever waiting for the GPU.
#[derive(Default)]
struct PreviewGrabber {
    staging: Option<ID3D11Texture2D>,
    in_flight: bool,
    last: Option<Instant>,
    failed: bool,
    ready: Option<Arc<Thumbnail>>,
}

impl PreviewGrabber {
    fn poll(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        frame: &ID3D11Texture2D,
        width: u32,
        height: u32,
    ) {
        if self.failed {
            return;
        }
        if let Err(e) = self.try_poll(device, context, frame, width, height) {
            diag::log(format!("clip previews are off: {e}"));
            self.failed = true;
            self.staging = None;
        }
    }

    fn try_poll(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        frame: &ID3D11Texture2D,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        if !self.in_flight {
            if self.last.is_some_and(|t| t.elapsed() < PREVIEW_INTERVAL) {
                return Ok(());
            }
            let staging = match &self.staging {
                Some(tex) => tex,
                None => self
                    .staging
                    .insert(create_nv12_staging(device, width, height)?),
            };
            // SAFETY: both textures are NV12, the same size, and belong to this device.
            unsafe { context.CopyResource(staging, frame) };
            self.in_flight = true;
            self.last = Some(Instant::now());
            return Ok(());
        }

        let Some(staging) = &self.staging else {
            self.in_flight = false;
            return Ok(());
        };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let flags = D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32;
        // SAFETY: mapping our own staging texture; it is unmapped below when this succeeds.
        match unsafe { context.Map(staging, 0, D3D11_MAP_READ, flags, Some(&mut mapped)) } {
            Ok(()) => {
                let pitch = mapped.RowPitch as usize;
                let len = pitch * (height as usize + height as usize / 2);
                // SAFETY: a mapped NV12 texture spans `RowPitch` bytes for every luma and chroma
                // row, and stays mapped until `Unmap`.
                let thumb = unsafe {
                    let bytes = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), len);
                    let thumb = crate::thumbnail::from_nv12(bytes, pitch, width, height);
                    context.Unmap(staging, 0);
                    thumb
                };
                self.in_flight = false;
                self.ready = thumb.map(Arc::new);
                Ok(())
            }
            Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => Ok(()),
            Err(e) => Err(format!("Map: {e}")),
        }
    }
}

struct ActivatedMft {
    mft: IMFTransform,
    event_gen: Option<IMFMediaEventGenerator>,
    in_stream_id: u32,
    out_stream_id: u32,
    d3d11_bound: bool,
    friendly_name: String,
    vendor: GpuVendor,
    cached_headers: Vec<u8>,
    tuning: String,
}

/// Zero-copy Windows capture + hardware encode session:
/// `IDXGIOutputDuplication` -> `D3D11VideoProcessor (BGRA->NV12)` -> `Hardware MFT (NVENC/AMF/QSV)`.
pub struct WindowsCaptureSession {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    output1: IDXGIOutput1,
    dupl: Option<IDXGIOutputDuplication>,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    video_enum: ID3D11VideoProcessorEnumerator,
    video_proc: ID3D11VideoProcessor,
    nv12_ring: Vec<Nv12Surface>,
    staging_nv12: Option<ID3D11Texture2D>,
    _dxgi_mgr: IMFDXGIDeviceManager,
    mft: IMFTransform,
    event_gen: Option<IMFMediaEventGenerator>,
    in_stream_id: u32,
    out_stream_id: u32,
    d3d11_bound: bool,
    need_input_tokens: u32,
    have_output_tokens: u32,
    cached_headers: Vec<u8>,
    pub codec: VideoCodec,
    pub encoder_name: String,
    pub encoder_vendor: GpuVendor,
    pub zero_copy: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub settings: String,
    session_start: Instant,
    last_pts_100ns: i64,
    last_output_pts_100ns: i64,
    last_slot: Option<usize>,
    clock: FrameClock,
    slots: SlotTracker,
    pending: VecDeque<(usize, i64)>,
    last_encoder_progress: Instant,
    ready_packets: Vec<EncodedPacket>,
    skipped_frames: u64,
    health: CaptureWindow,
    frame_late_us: u64,
    frame_stages: StageTimes,
    repeat_run: u64,
    consecutive_dupl_failures: u32,
    preview: PreviewGrabber,
    _timer_resolution: TimerResolutionGuard,
    // IMPORTANT: Keep last so all COM/MF/D3D11 interfaces drop before `MFShutdown`/`CoUninitialize`.
    _mf_com_guard: MfComGuard,
}

impl WindowsCaptureSession {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        codec: VideoCodec,
        encoder_adapter_id: Option<&str>,
        display_id: Option<&str>,
        resolution: Resolution,
        fps: u32,
        bitrate_kbps: u32,
        session_start: Instant,
    ) -> Result<Self, String> {
        let mf_com_guard = MfComGuard::init()?;

        // SAFETY: standard DXGI factory creation.
        let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }
            .map_err(|e| format!("CreateDXGIFactory1 failed: {e}"))?;

        let (adapter, output1, src_w, src_h, adapter_vendor) =
            find_adapter_and_output(&factory, display_id)?;
        let encoder_vendor = encoder_adapter_id
            .and_then(|id| adapter_vendor_by_id(&factory, id))
            .unwrap_or(adapter_vendor);
        let (target_w, target_h) = resolution.resolve(src_w, src_h);
        let out_w = (target_w.min(src_w) & !1).max(64);
        let out_h = (target_h.min(src_h) & !1).max(64);
        let fps = fps.clamp(1, 240);

        let levels = [D3D_FEATURE_LEVEL_11_0];
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let adapter_base: IDXGIAdapter =
            adapter.cast().map_err(|e| format!("adapter cast: {e}"))?;

        // SAFETY: creating hardware D3D11 device with video support on selected GPU adapter.
        unsafe {
            D3D11CreateDevice(
                &adapter_base,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(|e| format!("D3D11CreateDevice failed: {e}"))?;

        let device = device.ok_or_else(|| "D3D11 device missing".to_string())?;
        let context = context.ok_or_else(|| "D3D11 context missing".to_string())?;

        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            // SAFETY: enabling D3D11 multithread guard required by Media Foundation D3D manager.
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }

        let gpu_priority = crate::win_sched::raise_gpu_priority(&device);

        // SAFETY: creating DXGI desktop duplication session (zero DLL injection).
        let dupl = unsafe { output1.DuplicateOutput(&device) }
            .map_err(|e| format!("DXGI DuplicateOutput failed: {e}"))?;

        let display = describe_display(&dupl, &adapter_base, src_w, src_h);

        let video_device: ID3D11VideoDevice = device
            .cast()
            .map_err(|e| format!("ID3D11VideoDevice unsupported on GPU: {e}"))?;
        let video_context: ID3D11VideoContext = context
            .cast()
            .map_err(|e| format!("ID3D11VideoContext unsupported on GPU: {e}"))?;

        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputWidth: src_w,
            InputHeight: src_h,
            OutputWidth: out_w,
            OutputHeight: out_h,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            ..Default::default()
        };
        // SAFETY: creating GPU fixed-function BGRA -> NV12 video processor.
        let video_enum = unsafe { video_device.CreateVideoProcessorEnumerator(&content_desc) }
            .map_err(|e| format!("CreateVideoProcessorEnumerator: {e}"))?;
        // SAFETY: creating video processor instance 0.
        let video_proc = unsafe { video_device.CreateVideoProcessor(&video_enum, 0) }
            .map_err(|e| format!("CreateVideoProcessor: {e}"))?;
        set_video_processor_bt709(&video_context, &video_proc);

        let nv12_ring = (0..NV12_POOL_LEN)
            .map(|_| create_nv12_surface(&device, &video_device, &video_enum, out_w, out_h))
            .collect::<Result<Vec<_>, _>>()?;

        // Bind D3D11 device into IMFDXGIDeviceManager for zero-copy hardware encoding.
        let mut reset_token = 0u32;
        let mut dxgi_mgr: Option<IMFDXGIDeviceManager> = None;
        // SAFETY: creating Media Foundation DXGI device manager.
        unsafe { MFCreateDXGIDeviceManager(&mut reset_token, &mut dxgi_mgr) }
            .map_err(|e| format!("MFCreateDXGIDeviceManager: {e}"))?;
        let dxgi_mgr = dxgi_mgr.ok_or_else(|| "DXGI device manager missing".to_string())?;
        // SAFETY: resetting manager with our D3D11 device.
        unsafe { dxgi_mgr.ResetDevice(&device, reset_token) }
            .map_err(|e| format!("ResetDevice: {e}"))?;

        let activated = activate_hw_encoder(
            codec,
            encoder_vendor,
            adapter_vendor,
            &dxgi_mgr,
            out_w,
            out_h,
            fps,
            bitrate_kbps,
        )?;

        let staging_nv12 = if activated.d3d11_bound {
            None
        } else {
            Some(create_nv12_staging(&device, out_w, out_h)?)
        };

        let zero_copy = activated.d3d11_bound && activated.vendor == adapter_vendor;

        Ok(Self {
            device,
            context,
            output1,
            dupl: Some(dupl),
            video_device,
            video_context,
            video_enum,
            video_proc,
            nv12_ring,
            staging_nv12,
            _dxgi_mgr: dxgi_mgr,
            mft: activated.mft,
            event_gen: activated.event_gen,
            in_stream_id: activated.in_stream_id,
            out_stream_id: activated.out_stream_id,
            d3d11_bound: activated.d3d11_bound,
            need_input_tokens: 0,
            have_output_tokens: 0,
            cached_headers: activated.cached_headers,
            codec,
            encoder_name: activated.friendly_name,
            encoder_vendor: activated.vendor,
            zero_copy,
            width: out_w,
            height: out_h,
            fps,
            settings: format!("{display} {gpu_priority} {}", activated.tuning),
            session_start,
            last_pts_100ns: -1,
            last_output_pts_100ns: -1,
            last_slot: None,
            clock: FrameClock::new(fps, Instant::now()),
            slots: SlotTracker::new(NV12_POOL_LEN, NV12_POOL_MAX),
            pending: VecDeque::new(),
            last_encoder_progress: Instant::now(),
            ready_packets: Vec::new(),
            skipped_frames: 0,
            health: CaptureWindow::default(),
            frame_late_us: 0,
            frame_stages: StageTimes::default(),
            repeat_run: 0,
            consecutive_dupl_failures: 0,
            preview: PreviewGrabber::default(),
            _timer_resolution: TimerResolutionGuard::new(),
            _mf_com_guard: mf_com_guard,
        })
    }

    fn check_device_alive(&self, context: &str) -> Result<(), CaptureStepError> {
        // SAFETY: querying D3D11 device health to detect GPU reset/TDR immediately.
        if let Err(reason) = unsafe { self.device.GetDeviceRemovedReason() } {
            return Err(CaptureStepError::NeedsRebuild(format!(
                "{context} (GPU device removed: {reason})"
            )));
        }
        Ok(())
    }

    fn reacquire_duplication(&mut self) -> Result<(), CaptureStepError> {
        // Release the old duplication handle FIRST as required by DXGI before recreating.
        self.dupl = None;
        self.check_device_alive("DXGI duplication lost")?;
        // SAFETY: recreating DXGI output duplication after releasing the old instance.
        match unsafe { self.output1.DuplicateOutput(&self.device) } {
            Ok(new_dupl) => {
                self.dupl = Some(new_dupl);
                self.consecutive_dupl_failures = 0;
                Ok(())
            }
            Err(err) => {
                self.consecutive_dupl_failures = self.consecutive_dupl_failures.saturating_add(1);
                let msg = format!("DXGI DuplicateOutput: {err}");
                if is_fatal_dxgi_code(err.code())
                    || self.consecutive_dupl_failures >= MAX_CONSECUTIVE_DUPL_FAILURES
                {
                    Err(CaptureStepError::NeedsRebuild(msg))
                } else {
                    Err(CaptureStepError::Transient(msg))
                }
            }
        }
    }

    /// Runs one output frame: waits for its deadline while feeding the encoder, grabs the newest
    /// desktop image once, and queues it. Encoded packets are collected with [`Self::take_packets`].
    pub fn step(&mut self) -> Result<(), CaptureStepError> {
        self.frame_late_us = 0;
        self.frame_stages = StageTimes::default();
        let result = self.run_step();
        self.health.max_late_us = self.health.max_late_us.max(self.frame_late_us);
        self.health.stages = self.health.stages.max(self.frame_stages);
        result
    }

    fn run_step(&mut self) -> Result<(), CaptureStepError> {
        self.wait_until_due()?;
        if self.dupl.is_none() {
            self.reacquire_duplication()?;
        }

        let first_frame = self.last_slot.is_none();
        if !first_frame {
            let late = Instant::now().saturating_duration_since(self.clock.due());
            self.frame_late_us = late.as_micros() as u64;
        }
        let slot = self.next_capture_slot()?;
        let captured = match slot {
            Some(slot) => self.capture_into(slot)?,
            None => false,
        };
        if captured {
            self.last_slot = slot;
            self.health.new_frames += 1;
            self.repeat_run = 0;
        }
        let Some(current) = self.last_slot else {
            return Ok(());
        };
        self.preview.poll(
            &self.device,
            &self.context,
            &self.nv12_ring[current].0,
            self.width,
            self.height,
        );
        if first_frame {
            self.clock.restart(Instant::now());
        }

        if slot.is_none() || self.pending.len() >= MAX_PENDING_FRAMES {
            self.skipped_frames += 1;
        } else {
            if !captured {
                self.health.repeated_frames += 1;
                self.repeat_run += 1;
                self.health.longest_repeat_run =
                    self.health.longest_repeat_run.max(self.repeat_run);
            }
            self.enqueue(current);
        }
        self.pump_encoder()?;
        self.skipped_frames += self.clock.advance(Instant::now());
        Ok(())
    }

    pub fn take_packets(&mut self) -> Vec<EncodedPacket> {
        std::mem::take(&mut self.ready_packets)
    }

    /// The newest clip preview, if one finished since the last call.
    pub fn take_thumbnail(&mut self) -> Option<Arc<Thumbnail>> {
        self.preview.ready.take()
    }

    pub fn take_health(&mut self) -> CaptureWindow {
        CaptureWindow {
            target_fps: self.fps,
            surfaces: self.slots.len(),
            ..std::mem::take(&mut self.health)
        }
    }

    /// Lateness in microseconds and step timings of the most recent [`Self::step`].
    pub fn last_frame(&self) -> (u64, StageTimes) {
        (self.frame_late_us, self.frame_stages)
    }

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    fn wait_until_due(&mut self) -> Result<(), CaptureStepError> {
        loop {
            self.pump_encoder()?;
            let left = self.clock.due().saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            let nap = if self.pending.is_empty() {
                left
            } else {
                left.min(ENCODER_POLL_INTERVAL)
            };
            diag::enter(Stage::Waiting);
            std::thread::sleep(nap);
        }
    }

    /// Picks a surface the encoder is not using; `None` means the encoder is too far behind.
    fn next_capture_slot(&mut self) -> Result<Option<usize>, CaptureStepError> {
        match self.slots.choose() {
            SlotChoice::Free(slot) => Ok(Some(slot)),
            SlotChoice::Grow(slot) => {
                let surface = create_nv12_surface(
                    &self.device,
                    &self.video_device,
                    &self.video_enum,
                    self.width,
                    self.height,
                )
                .map_err(CaptureStepError::NeedsRebuild)?;
                self.nv12_ring.push(surface);
                self.slots.grown();
                Ok(Some(slot))
            }
            SlotChoice::Exhausted if self.pending.is_empty() => Ok(self.slots.release_oldest()),
            SlotChoice::Exhausted => Ok(None),
        }
    }

    /// Converts the newest desktop image into `slot`; returns `false` if nothing new was shown.
    fn capture_into(&mut self, slot: usize) -> Result<bool, CaptureStepError> {
        let first_frame = self.last_slot.is_none();
        let budget = if first_frame {
            Duration::from_millis(u64::from(FIRST_FRAME_WAIT_MS))
        } else {
            self.clock.period() / 4
        };
        let deadline = Instant::now() + budget;
        loop {
            let wait_ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u32;
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            let Some(dupl) = self.dupl.clone() else {
                return Err(CaptureStepError::Transient(
                    "DXGI duplication unavailable".into(),
                ));
            };
            diag::enter(Stage::Acquiring);
            let acquire_start = Instant::now();
            // SAFETY: acquiring next desktop duplication frame with timeout.
            let acquired = unsafe { dupl.AcquireNextFrame(wait_ms, &mut info, &mut resource) };
            self.frame_stages.acquire_us += acquire_start.elapsed().as_micros() as u64;
            match acquired {
                Ok(()) => {
                    self.health.screen_updates += u64::from(info.AccumulatedFrames);
                    self.consecutive_dupl_failures = 0;
                    let has_image = first_frame || info.LastPresentTime != 0;
                    diag::enter(Stage::Converting);
                    let convert_start = Instant::now();
                    let blit = if has_image {
                        self.blit_dxgi_resource_to_slot(resource, slot)
                    } else {
                        Ok(())
                    };
                    self.frame_stages.convert_us += convert_start.elapsed().as_micros() as u64;
                    // SAFETY: always release DXGI frame even on error.
                    let _ = unsafe { dupl.ReleaseFrame() };
                    if let Err(err) = blit {
                        self.check_device_alive(&err)?;
                        return Err(CaptureStepError::NeedsRebuild(err));
                    }
                    if has_image {
                        return Ok(true);
                    }
                    if Instant::now() >= deadline {
                        return Ok(false);
                    }
                }
                Err(err) if err.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
                Err(err) if err.code() == DXGI_ERROR_ACCESS_LOST => {
                    drop(dupl);
                    diag::log(format!(
                        "display mode or fullscreen changed, reconnecting {}",
                        Finding::CaptureInterrupted.tag()
                    ));
                    // Fullscreen transition / UAC / display mode change: drop old duplication first
                    // and back off if re-acquisition fails instead of tight-spinning the driver.
                    self.reacquire_duplication()?;
                    return Ok(false);
                }
                Err(err) => {
                    self.check_device_alive("AcquireNextFrame")?;
                    let msg = format!("AcquireNextFrame: {err}");
                    if is_fatal_dxgi_code(err.code()) {
                        return Err(CaptureStepError::NeedsRebuild(msg));
                    }
                    return Err(CaptureStepError::Transient(msg));
                }
            }
        }
    }

    fn enqueue(&mut self, slot: usize) {
        let pts_100ns = (self
            .clock
            .due()
            .saturating_duration_since(self.session_start)
            .as_nanos()
            / 100) as i64;
        if self.pending.is_empty() {
            self.last_encoder_progress = Instant::now();
        }
        self.pending.push_back((slot, pts_100ns));
        self.slots.mark_busy(slot, pts_100ns);
        self.health.max_backlog = self.health.max_backlog.max(self.pending.len());
    }

    /// Hands queued frames to the encoder as fast as it accepts them, without ever blocking.
    fn pump_encoder(&mut self) -> Result<(), CaptureStepError> {
        diag::enter(Stage::Encoding);
        let start = Instant::now();
        let result = self.feed_encoder();
        self.frame_stages.encoder_us = self
            .frame_stages
            .encoder_us
            .max(start.elapsed().as_micros() as u64);
        result
    }

    fn feed_encoder(&mut self) -> Result<(), CaptureStepError> {
        loop {
            self.poll_async_events();
            self.drain_ready_outputs()
                .map_err(CaptureStepError::NeedsRebuild)?;
            let Some(&(slot, pts_100ns)) = self.pending.front() else {
                return Ok(());
            };
            let encoder_ready = self.event_gen.is_none() || self.need_input_tokens > 0;
            if !encoder_ready || !self.submit_slot(slot, pts_100ns)? {
                break;
            }
            self.pending.pop_front();
            self.last_encoder_progress = Instant::now();
        }
        if self.last_encoder_progress.elapsed() > ENCODER_STALL_TIMEOUT {
            return Err(CaptureStepError::NeedsRebuild(
                "Hardware encoder stopped requesting input frames".into(),
            ));
        }
        Ok(())
    }

    fn blit_dxgi_resource_to_slot(
        &mut self,
        resource: Option<IDXGIResource>,
        slot: usize,
    ) -> Result<(), String> {
        let res = resource.ok_or_else(|| "missing desktop resource".to_string())?;
        let bgra_tex: ID3D11Texture2D = res
            .cast()
            .map_err(|e| format!("resource to ID3D11Texture2D: {e}"))?;

        let piv_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
        };
        let mut in_view = None;
        // SAFETY: creating transient input view for desktop frame texture.
        unsafe {
            self.video_device.CreateVideoProcessorInputView(
                &bgra_tex,
                &self.video_enum,
                &piv_desc,
                Some(&mut in_view),
            )
        }
        .map_err(|e| format!("CreateVideoProcessorInputView: {e}"))?;

        let mut stream = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(in_view),
            ..Default::default()
        }];

        // SAFETY: executing GPU-only BGRA -> NV12 color conversion + scaling.
        let blt_res = unsafe {
            self.video_context.VideoProcessorBlt(
                &self.video_proc,
                &self.nv12_ring[slot].1,
                0,
                &stream,
            )
        };
        // SAFETY: releasing the COM reference placed into `ManuallyDrop` above.
        unsafe { std::mem::ManuallyDrop::drop(&mut stream[0].pInputSurface) };
        blt_res.map_err(|e| format!("VideoProcessorBlt: {e}"))?;

        // SAFETY: flush GPU work before submitting DXGI surface to MFT.
        unsafe { self.context.Flush() };
        Ok(())
    }

    pub fn take_skipped_frames(&mut self) -> u64 {
        let skipped = std::mem::take(&mut self.skipped_frames);
        self.health.dropped_frames += skipped;
        skipped
    }

    /// Returns `false` when the encoder is momentarily full and the frame must be retried.
    fn submit_slot(&mut self, slot: usize, due_pts_100ns: i64) -> Result<bool, CaptureStepError> {
        let frame_dur_100ns = 10_000_000i64 / self.fps.max(1) as i64;
        let now_100ns = (self.session_start.elapsed().as_nanos() / 100) as i64;
        if self.last_pts_100ns >= 0
            && now_100ns > self.last_pts_100ns.saturating_add(MAX_PTS_JUMP_100NS)
        {
            return Err(CaptureStepError::NeedsRebuild(
                "Capture clock discontinuity detected".into(),
            ));
        }
        let pts_100ns = if self.last_pts_100ns < 0 {
            due_pts_100ns
        } else {
            due_pts_100ns.max(self.last_pts_100ns + 1_000)
        };

        let buf: IMFMediaBuffer = if self.d3d11_bound {
            // SAFETY: wrapping GPU NV12 texture in an `IMFDXGIBuffer` (zero CPU readback).
            unsafe {
                MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &self.nv12_ring[slot].0, 0, false)
            }
            .map_err(|e| {
                CaptureStepError::NeedsRebuild(format!("MFCreateDXGISurfaceBuffer: {e}"))
            })?
        } else {
            self.copy_nv12_to_cpu_buffer(slot)
                .map_err(CaptureStepError::NeedsRebuild)?
        };

        // SAFETY: creating Media Foundation sample wrapping our buffer.
        let sample: IMFSample = unsafe { MFCreateSample() }
            .map_err(|e| CaptureStepError::NeedsRebuild(format!("MFCreateSample: {e}")))?;
        // SAFETY: attaching buffer and timestamps to sample.
        unsafe {
            sample
                .AddBuffer(&buf)
                .map_err(|e| CaptureStepError::NeedsRebuild(format!("AddBuffer: {e}")))?;
            sample
                .SetSampleTime(pts_100ns)
                .map_err(|e| CaptureStepError::NeedsRebuild(format!("SetSampleTime: {e}")))?;
            sample
                .SetSampleDuration(frame_dur_100ns)
                .map_err(|e| CaptureStepError::NeedsRebuild(format!("SetSampleDuration: {e}")))?;
        }

        // SAFETY: submitting sample to MFT input stream.
        let hr = unsafe { self.mft.ProcessInput(self.in_stream_id, &sample, 0) };
        match hr {
            Ok(()) => {
                self.last_pts_100ns = pts_100ns;
                if self.event_gen.is_some() {
                    self.need_input_tokens = self.need_input_tokens.saturating_sub(1);
                }
                Ok(true)
            }
            Err(err) if err.code() == MF_E_NOTACCEPTING => Ok(false),
            Err(err) => {
                self.check_device_alive("MFT ProcessInput")?;
                Err(CaptureStepError::NeedsRebuild(format!(
                    "MFT ProcessInput: {err}"
                )))
            }
        }
    }

    fn copy_nv12_to_cpu_buffer(&self, slot: usize) -> Result<IMFMediaBuffer, String> {
        let staging = self
            .staging_nv12
            .as_ref()
            .ok_or_else(|| "NV12 staging texture missing".to_string())?;
        // SAFETY: copying GPU NV12 texture to CPU-readable staging texture.
        unsafe {
            self.context.CopyResource(staging, &self.nv12_ring[slot].0);
        }
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: mapping staging texture for CPU read.
        unsafe {
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }
        .map_err(|e| format!("Map(NV12 staging): {e}"))?;

        let y_h = self.height as usize;
        let uv_h = (self.height / 2) as usize;
        let row_bytes = self.width as usize;
        let total_bytes = row_bytes * (y_h + uv_h);

        let buf = unsafe { MFCreateMemoryBuffer(total_bytes as u32) }
            .map_err(|e| format!("MFCreateMemoryBuffer(NV12): {e}"))?;
        let mut dst_ptr: *mut u8 = ptr::null_mut();
        // SAFETY: locking MF memory buffer for NV12 copy.
        let lock_res = unsafe { buf.Lock(&mut dst_ptr, None, None) };
        if let Err(e) = lock_res {
            // SAFETY: always unmap staging texture.
            unsafe { self.context.Unmap(staging, 0) };
            return Err(format!("Lock(NV12): {e}"));
        }

        let src_base = mapped.pData.cast::<u8>();
        let src_pitch = mapped.RowPitch as usize;
        for row in 0..(y_h + uv_h) {
            // SAFETY: copying tightly packed NV12 scanlines into valid MF buffer.
            unsafe {
                ptr::copy_nonoverlapping(
                    src_base.add(row * src_pitch),
                    dst_ptr.add(row * row_bytes),
                    row_bytes,
                );
            }
        }
        // SAFETY: unlocking MF buffer and unmapping staging texture.
        unsafe {
            let _ = buf.Unlock();
            let _ = buf.SetCurrentLength(total_bytes as u32);
            self.context.Unmap(staging, 0);
        }
        Ok(buf)
    }

    fn poll_async_events(&mut self) {
        let Some(eg) = &self.event_gen else {
            return;
        };
        loop {
            // SAFETY: non-blocking poll of async MFT event queue.
            match unsafe { eg.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(ev) => {
                    // SAFETY: querying MF event type ID.
                    let ev_type = unsafe { ev.GetType() }.unwrap_or(0);
                    if ev_type == METransformNeedInput.0 as u32 {
                        self.need_input_tokens = self.need_input_tokens.saturating_add(1);
                    } else if ev_type == METransformHaveOutput.0 as u32 {
                        self.have_output_tokens = self.have_output_tokens.saturating_add(1);
                    }
                }
                Err(err) if err.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                Err(_) => break,
            }
        }
    }

    fn drain_ready_outputs(&mut self) -> Result<(), String> {
        if self.event_gen.is_some() {
            while self.have_output_tokens > 0 {
                self.have_output_tokens -= 1;
                if let Some(pkt) = self.process_one_output()? {
                    self.ready_packets.push(pkt);
                }
                self.poll_async_events();
            }
        } else {
            while let Some(pkt) = self.process_one_output()? {
                self.ready_packets.push(pkt);
            }
        }
        Ok(())
    }

    fn process_one_output(&mut self) -> Result<Option<EncodedPacket>, String> {
        // SAFETY: querying MFT output stream requirements.
        let info = unsafe { self.mft.GetOutputStreamInfo(self.out_stream_id) }
            .map_err(|e| format!("GetOutputStreamInfo: {e}"))?;

        let mft_provides_samples = (info.dwFlags
            & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32))
            != 0;

        let caller_sample = if mft_provides_samples {
            None
        } else {
            let alloc_size = info.cbSize.max(512 * 1024);
            // SAFETY: allocating output buffer for compressed bitstream packets.
            let out_sample =
                unsafe { MFCreateSample() }.map_err(|e| format!("MFCreateSample(out): {e}"))?;
            // SAFETY: creating contiguous memory buffer for encoded bitstream.
            let mem_buf = unsafe { MFCreateMemoryBuffer(alloc_size) }
                .map_err(|e| format!("MFCreateMemoryBuffer: {e}"))?;
            // SAFETY: attaching buffer to output sample.
            unsafe {
                out_sample
                    .AddBuffer(&mem_buf)
                    .map_err(|e| format!("AddBuffer(out): {e}"))?;
            }
            Some(out_sample)
        };

        let mut out_bufs = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: self.out_stream_id,
            pSample: std::mem::ManuallyDrop::new(caller_sample),
            dwStatus: 0,
            pEvents: std::mem::ManuallyDrop::new(None),
        }];
        let mut status = 0u32;

        // SAFETY: polling Hardware MFT for compressed output sample.
        let hr = unsafe { self.mft.ProcessOutput(0, &mut out_bufs, &mut status) };
        let produced =
            // SAFETY: taking ownership back out of `ManuallyDrop`.
            unsafe { std::mem::ManuallyDrop::take(&mut out_bufs[0].pSample) };
        // SAFETY: releasing any events interface returned by MFT.
        unsafe { std::mem::ManuallyDrop::drop(&mut out_bufs[0].pEvents) };

        if let Err(err) = hr {
            if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT {
                return Ok(None);
            }
            if err.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                // Re-accept updated output type and refresh cached sequence header.
                // SAFETY: querying updated output type on stream change.
                if let Ok(new_out) =
                    unsafe { self.mft.GetOutputAvailableType(self.out_stream_id, 0) }
                {
                    let _ = unsafe { self.mft.SetOutputType(self.out_stream_id, &new_out, 0) };
                    if let Some(hdr) = extract_sequence_header(&new_out) {
                        self.cached_headers = hdr;
                    }
                }
                return Ok(None);
            }
            return Err(format!("MFT ProcessOutput: {err}"));
        }

        let Some(sample) = produced else {
            return Ok(None);
        };
        // SAFETY: converting sample buffers into a single contiguous buffer.
        let Ok(contig) = (unsafe { sample.ConvertToContiguousBuffer() }) else {
            return Ok(None);
        };

        let mut ptr_data: *mut u8 = ptr::null_mut();
        let mut cur_len = 0u32;
        // SAFETY: locking MF memory buffer to copy out compressed elementary bitstream.
        if unsafe { contig.Lock(&mut ptr_data, None, Some(&mut cur_len)) }.is_err() {
            return Ok(None);
        }
        let mut bytes = if !ptr_data.is_null() && cur_len > 0 {
            // SAFETY: `ptr_data` is valid for `cur_len` bytes until `Unlock`.
            unsafe { std::slice::from_raw_parts(ptr_data, cur_len as usize) }.to_vec()
        } else {
            Vec::new()
        };
        // SAFETY: balanced with `Lock`.
        let _ = unsafe { contig.Unlock() };

        if bytes.is_empty() {
            return Ok(None);
        }

        // Capture any in-band parameter sets (SPS/PPS or VPS/SPS/PPS) for future keyframes.
        update_cached_headers(self.codec, &bytes, &mut self.cached_headers);

        // SAFETY: reading sample metadata & clean-point flag.
        let clean_point =
            unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0;
        let is_key = clean_point || contains_idr_for_codec(self.codec, &bytes);

        // Guarantee every keyframe in the ring buffer carries parameter sets so replays stay valid
        // even after older GOPs are evicted.
        if is_key && !self.cached_headers.is_empty() && !has_param_sets(self.codec, &bytes) {
            let mut combined = Vec::with_capacity(self.cached_headers.len() + bytes.len());
            combined.extend_from_slice(&self.cached_headers);
            combined.extend_from_slice(&bytes);
            bytes = combined;
        }

        // SAFETY: reading sample timestamp metadata.
        let pts_100ns = unsafe { sample.GetSampleTime() }.unwrap_or(0).max(0);
        self.slots.complete(pts_100ns);
        let latency_us =
            (self.session_start.elapsed().as_micros() as u64).saturating_sub(pts_100ns as u64 / 10);
        self.health.max_latency_us = self.health.max_latency_us.max(latency_us);
        if pts_100ns < self.last_output_pts_100ns {
            self.health.reordered_outputs += 1;
        }
        self.last_output_pts_100ns = pts_100ns;
        let pts_us = (pts_100ns / 10) as u64;
        let dur_us = (unsafe { sample.GetSampleDuration() }
            .unwrap_or(10_000_000 / self.fps.max(1) as i64)
            .max(10)
            / 10) as u32;

        Ok(Some(EncodedPacket {
            track: TrackKind::Video,
            pts_us,
            dts_us: pts_us,
            duration_us: dur_us,
            is_keyframe: is_key,
            data: bytes.into(),
        }))
    }
}

impl Drop for WindowsCaptureSession {
    fn drop(&mut self) {
        // Drop duplication handle first and flush MFT without blocking on `COMMAND_DRAIN`.
        // `_mf_com_guard` runs `MFShutdown` + `CoUninitialize` after all COM fields drop.
        self.dupl = None;
        // SAFETY: notifying MFT of stream end while COM and MF are still initialized.
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
    }
}

fn describe_display(
    dupl: &IDXGIOutputDuplication,
    adapter: &IDXGIAdapter,
    width: u32,
    height: u32,
) -> String {
    // SAFETY: reading the description of a live duplication object.
    let desc = unsafe { dupl.GetDesc() };
    let rate = desc.ModeDesc.RefreshRate;
    format!(
        "screen={width}x{height}@{:.0}Hz screen_in_system_memory={} gpu_driver={}",
        rate.Numerator as f32 / rate.Denominator.max(1) as f32,
        desc.DesktopImageInSystemMemory.as_bool(),
        crate::win_sysinfo::driver_version(adapter),
    )
}

type Nv12Surface = (ID3D11Texture2D, ID3D11VideoProcessorOutputView);

fn create_nv12_surface(
    device: &ID3D11Device,
    video_device: &ID3D11VideoDevice,
    video_enum: &ID3D11VideoProcessorEnumerator,
    width: u32,
    height: u32,
) -> Result<Nv12Surface, String> {
    let pov_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
        },
    };
    let mut nv12_desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32,
        ..Default::default()
    };
    let mut nv12_tex: Option<ID3D11Texture2D> = None;
    // SAFETY: allocating NV12 surface in GPU VRAM; fall back to `RENDER_TARGET` alone if
    // the GPU driver rejects `D3D11_BIND_VIDEO_ENCODER` combined with `RENDER_TARGET`.
    if unsafe { device.CreateTexture2D(&nv12_desc, None, Some(&mut nv12_tex)) }.is_err() {
        nv12_desc.BindFlags = D3D11_BIND_RENDER_TARGET.0 as u32;
        unsafe { device.CreateTexture2D(&nv12_desc, None, Some(&mut nv12_tex)) }
            .map_err(|e| format!("CreateTexture2D(NV12): {e}"))?;
    }
    let nv12_tex = nv12_tex.ok_or_else(|| "NV12 texture missing".to_string())?;

    let mut nv12_out_view: Option<ID3D11VideoProcessorOutputView> = None;
    // SAFETY: binding NV12 texture as video processor output view.
    unsafe {
        video_device.CreateVideoProcessorOutputView(
            &nv12_tex,
            video_enum,
            &pov_desc,
            Some(&mut nv12_out_view),
        )
    }
    .map_err(|e| format!("CreateVideoProcessorOutputView: {e}"))?;
    let nv12_out_view = nv12_out_view.ok_or_else(|| "NV12 output view missing".to_string())?;
    Ok((nv12_tex, nv12_out_view))
}

fn create_nv12_staging(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<ID3D11Texture2D, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut tex: Option<ID3D11Texture2D> = None;
    // SAFETY: creating CPU-readable NV12 staging texture for non-D3D11 MFT fallback.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex)) }
        .map_err(|e| format!("CreateTexture2D(NV12 staging): {e}"))?;
    tex.ok_or_else(|| "NV12 staging texture missing".to_string())
}

fn contains_idr_for_codec(codec: VideoCodec, annex_b: &[u8]) -> bool {
    match codec {
        VideoCodec::H264 => rhea_mux::split_annex_b(annex_b)
            .into_iter()
            .any(|nal| nal.first().is_some_and(|&b| matches!(b & 0x1F, 5 | 7))),
        VideoCodec::Hevc => rhea_mux::split_annex_b(annex_b).into_iter().any(|nal| {
            nal.first()
                .is_some_and(|&b| matches!((b >> 1) & 0x3F, 19 | 20 | 21 | 32 | 33))
        }),
        VideoCodec::Av1 => false,
    }
}

fn has_param_sets(codec: VideoCodec, annex_b: &[u8]) -> bool {
    let nals = rhea_mux::split_annex_b(annex_b);
    match codec {
        VideoCodec::H264 => {
            let mut sps = false;
            let mut pps = false;
            for nal in nals {
                if let Some(&b) = nal.first() {
                    match b & 0x1F {
                        7 => sps = true,
                        8 => pps = true,
                        _ => {}
                    }
                }
            }
            sps && pps
        }
        VideoCodec::Hevc => {
            let mut vps = false;
            let mut sps = false;
            let mut pps = false;
            for nal in nals {
                if let Some(&b) = nal.first() {
                    match (b >> 1) & 0x3F {
                        32 => vps = true,
                        33 => sps = true,
                        34 => pps = true,
                        _ => {}
                    }
                }
            }
            vps && sps && pps
        }
        VideoCodec::Av1 => true,
    }
}

fn update_cached_headers(codec: VideoCodec, annex_b: &[u8], cache: &mut Vec<u8>) {
    if !cache.is_empty() && has_param_sets(codec, cache) {
        return;
    }
    let nals = rhea_mux::split_annex_b(annex_b);
    let mut rebuilt = Vec::new();
    match codec {
        VideoCodec::H264 => {
            for nal in nals {
                if nal.first().is_some_and(|&b| matches!(b & 0x1F, 7 | 8)) {
                    rebuilt.extend_from_slice(&[0, 0, 0, 1]);
                    rebuilt.extend_from_slice(nal);
                }
            }
        }
        VideoCodec::Hevc => {
            for nal in nals {
                if nal
                    .first()
                    .is_some_and(|&b| matches!((b >> 1) & 0x3F, 32..=34))
                {
                    rebuilt.extend_from_slice(&[0, 0, 0, 1]);
                    rebuilt.extend_from_slice(nal);
                }
            }
        }
        VideoCodec::Av1 => {}
    }
    if has_param_sets(codec, &rebuilt) {
        *cache = rebuilt;
    }
}

fn extract_sequence_header(mt: &IMFMediaType) -> Option<Vec<u8>> {
    // SAFETY: querying optional sequence header blob from MF output media type.
    let len = unsafe { mt.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) }.ok()? as usize;
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len];
    // SAFETY: reading blob into sized buffer.
    unsafe { mt.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut buf, None) }.ok()?;
    Some(buf)
}

fn adapter_vendor_by_id(factory: &IDXGIFactory1, id: &str) -> Option<GpuVendor> {
    (0..)
        // SAFETY: enumerating adapters until DXGI reports there are no more.
        .map_while(|idx| unsafe { factory.EnumAdapters1(idx) }.ok())
        // SAFETY: `GetDesc1` only reads adapter metadata.
        .filter_map(|adapter| unsafe { adapter.GetDesc1() }.ok())
        .find(|desc| luid_to_id(desc.AdapterLuid) == id)
        .map(|desc| GpuVendor::from_pci_id(desc.VendorId))
}

type CaptureTarget = (IDXGIAdapter1, IDXGIOutput1, u32, u32, GpuVendor);

/// Finds the wanted display on any graphics card, else the main display, else the first one.
fn find_adapter_and_output(
    factory: &IDXGIFactory1,
    display_id: Option<&str>,
) -> Result<CaptureTarget, String> {
    let mut main: Option<CaptureTarget> = None;
    let mut first: Option<CaptureTarget> = None;
    let mut idx = 0u32;
    loop {
        // SAFETY: iterating DXGI adapters.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(idx) }) else {
            break;
        };
        idx += 1;
        // SAFETY: reading adapter descriptor.
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        let vendor = GpuVendor::from_pci_id(desc.VendorId);
        let mut out_idx = 0u32;
        // SAFETY: enumerating outputs on this adapter until DXGI reports there are no more.
        while let Ok(out) = unsafe { adapter.EnumOutputs(out_idx) } {
            out_idx += 1;
            let Ok(out1) = out.cast::<IDXGIOutput1>() else {
                continue;
            };
            // SAFETY: `GetDesc` only reads the output's name and position.
            let Ok(odesc) = (unsafe { out.GetDesc() }) else {
                continue;
            };
            let area = odesc.DesktopCoordinates;
            let w = (area.right - area.left).max(1) as u32;
            let h = (area.bottom - area.top).max(1) as u32;
            let target = (adapter.clone(), out1, w, h, vendor);
            if display_id == Some(decode_utf16_z(&odesc.DeviceName).as_str()) {
                return Ok(target);
            }
            if main.is_none() && area.left == 0 && area.top == 0 {
                main = Some(target);
            } else if first.is_none() {
                first = Some(target);
            }
        }
    }
    if let Some(id) = display_id {
        diag::log(format!("display {id} is not connected, using the main one"));
    }
    main.or(first)
        .ok_or_else(|| "No display is connected to a graphics card".to_string())
}

fn refresh_rate(device_name: &[u16; 32]) -> Option<u32> {
    let mut mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `device_name` is a NUL-terminated name from DXGI and `mode` is sized for the call.
    let ok = unsafe {
        EnumDisplaySettingsW(
            PCWSTR(device_name.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut mode,
        )
    };
    // Windows reports 0 or 1 for "hardware default".
    (ok.as_bool() && mode.dmDisplayFrequency > 1).then_some(mode.dmDisplayFrequency)
}

#[allow(clippy::too_many_arguments)]
fn activate_hw_encoder(
    codec: VideoCodec,
    preferred_vendor: GpuVendor,
    adapter_vendor: GpuVendor,
    dxgi_mgr: &IMFDXGIDeviceManager,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_kbps: u32,
) -> Result<ActivatedMft, String> {
    let subtype = match codec {
        VideoCodec::H264 => MFVideoFormat_H264,
        VideoCodec::Hevc => MFVideoFormat_HEVC,
        VideoCodec::Av1 => MFVideoFormat_AV1,
    };
    let out_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let mut activates_ptr: *mut Option<IMFActivate> = ptr::null_mut();
    let mut count = 0u32;

    // SAFETY: enumerating matching Hardware MFTs.
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(&out_info),
            &mut activates_ptr,
            &mut count,
        )
    }
    .map_err(|e| format!("MFTEnumEx failed: {e}"))?;

    if activates_ptr.is_null() || count == 0 {
        return Err(format!(
            "No Windows Hardware MFT found for {}",
            codec.label()
        ));
    }

    // SAFETY: taking ownership of returned `IMFActivate` array.
    let slice = unsafe { std::slice::from_raw_parts_mut(activates_ptr, count as usize) };
    let mut candidates: Vec<(IMFActivate, String, GpuVendor)> = Vec::with_capacity(count as usize);
    for slot in slice.iter_mut() {
        if let Some(act) = slot.take() {
            let friendly = read_mft_string_attr(&act, &MFT_FRIENDLY_NAME_Attribute)
                .unwrap_or_else(|| format!("Hardware {} MFT", codec.label()));
            let vendor = detect_activate_vendor(&act, &friendly);
            candidates.push((act, friendly, vendor));
        }
    }
    // SAFETY: freeing `MFTEnumEx` array buffer.
    unsafe { CoTaskMemFree(Some(activates_ptr.cast())) };

    // The chosen graphics card first, then the display's own card, which needs no copying.
    candidates.sort_by_key(|(_, _, v)| (*v != preferred_vendor, *v != adapter_vendor));

    let mut last_err = format!("Failed to configure {} Hardware MFT", codec.label());
    for (act, friendly, vendor) in candidates {
        // Another vendor's encoder cannot open this device's textures, so it gets CPU copies.
        let shares_device = vendor == adapter_vendor || matches!(vendor, GpuVendor::Other(_));
        match configure_single_mft(
            &act,
            friendly,
            vendor,
            codec,
            subtype,
            shares_device.then_some(dxgi_mgr),
            width,
            height,
            fps,
            bitrate_kbps,
        ) {
            Ok(activated) => return Ok(activated),
            Err(err) => {
                diag::log(format!("encoder skipped: {err}"));
                last_err = err;
            }
        }
    }

    Err(last_err)
}

#[allow(clippy::too_many_arguments)]
fn configure_single_mft(
    activate: &IMFActivate,
    friendly_name: String,
    vendor: GpuVendor,
    codec: VideoCodec,
    subtype: GUID,
    dxgi_mgr: Option<&IMFDXGIDeviceManager>,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_kbps: u32,
) -> Result<ActivatedMft, String> {
    // SAFETY: activating hardware encoder COM object.
    let mft: IMFTransform = unsafe { activate.ActivateObject() }
        .map_err(|e| format!("ActivateObject({friendly_name}): {e}"))?;

    // 1. Unlock Async MFT FIRST (required by AMD AMF, NVIDIA NVENC, and Intel QSV MFTs
    // before ANY SetOutputType / SetInputType / ProcessMessage call).
    let mut is_async = false;
    let mut d3d11_aware = false;
    // SAFETY: reading transform attributes.
    if let Ok(attrs) = unsafe { mft.GetAttributes() } {
        if unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0) != 0 {
            // SAFETY: unlocking async MFT capabilities as required by Media Foundation.
            unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }
                .map_err(|e| format!("MFT async unlock: {e}"))?;
            is_async = true;
        }
        d3d11_aware = unsafe { attrs.GetUINT32(&MF_SA_D3D11_AWARE) }.unwrap_or(0) != 0;
    }

    let event_gen = if is_async {
        Some(
            mft.cast::<IMFMediaEventGenerator>()
                .map_err(|e| format!("MFT IMFMediaEventGenerator: {e}"))?,
        )
    } else {
        None
    };

    // 2. Query stream IDs (most encoders return E_NOTIMPL meaning both are 0).
    let mut in_ids = [0u32; 1];
    let mut out_ids = [0u32; 1];
    // SAFETY: querying MFT stream IDs.
    let (in_stream_id, out_stream_id) =
        if unsafe { mft.GetStreamIDs(&mut in_ids, &mut out_ids) }.is_ok() {
            (in_ids[0], out_ids[0])
        } else {
            (0, 0)
        };

    // 3. Bind D3D11 DXGI manager AFTER async unlock for zero-copy VRAM encoding.
    let d3d11_bound = match dxgi_mgr {
        Some(mgr) if d3d11_aware => {
            // SAFETY: the message takes the raw `IMFDXGIDeviceManager` pointer value.
            unsafe { mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize) }
                .is_ok()
        }
        _ => false,
    };

    // 4. Best-effort ICodecAPI tuning: peak-constrained VBR, quality preset, 2-second GOP,
    // no B-frames.
    let mut tuning = String::from("codec_api=unavailable");
    if let Ok(codec_api) = mft.cast::<ICodecAPI>() {
        let bitrate_bps = bitrate_kbps.saturating_mul(1000);
        let pixel_rate = u64::from(width) * u64::from(height) * u64::from(fps);
        let quality_vs_speed: u32 = if pixel_rate <= QUALITY_PRESET_MAX_PIXEL_RATE {
            100
        } else {
            50
        };
        let low_lat = VARIANT::from(false);
        let rc_mode = VARIANT::from(eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32);
        let quality = VARIANT::from(quality_vs_speed);
        let gop = VARIANT::from(fps.max(1).saturating_mul(2));
        let mean_br = VARIANT::from(bitrate_bps);
        let max_br = VARIANT::from(bitrate_bps.saturating_add(bitrate_bps / 2));
        let b_frames = VARIANT::from(0u32);
        let rejected: Vec<&str> = [
            ("low_latency", &CODECAPI_AVLowLatencyMode, &low_lat),
            (
                "rate_control",
                &CODECAPI_AVEncCommonRateControlMode,
                &rc_mode,
            ),
            ("quality", &CODECAPI_AVEncCommonQualityVsSpeed, &quality),
            ("gop", &CODECAPI_AVEncMPVGOPSize, &gop),
            (
                "b_frames",
                &CODECAPI_AVEncMPVDefaultBPictureCount,
                &b_frames,
            ),
            ("mean_bitrate", &CODECAPI_AVEncCommonMeanBitRate, &mean_br),
            ("max_bitrate", &CODECAPI_AVEncCommonMaxBitRate, &max_br),
        ]
        .into_iter()
        // SAFETY: passing valid `VARIANT` values to optional `ICodecAPI` properties.
        .filter(|(_, key, value)| unsafe { codec_api.SetValue(*key, *value) }.is_err())
        .map(|(name, _, _)| name)
        .collect();
        tuning = format!("codec_api_rejected=[{}]", rejected.join(","));
    }

    // 5. Configure Output Media Type (H.264 / HEVC / AV1).
    set_output_media_type(
        &mft,
        out_stream_id,
        codec,
        subtype,
        width,
        height,
        fps,
        bitrate_kbps,
    )?;

    // 6. Configure Input Media Type (NV12) — prefer driver-enumerated NV12 template first.
    set_input_media_type(&mft, in_stream_id, width, height, fps)?;

    // 7. Start streaming (triggers initial `METransformNeedInput` on async MFTs).
    // SAFETY: standard Media Foundation streaming lifecycle notifications.
    unsafe {
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
            .map_err(|e| format!("MFT START_OF_STREAM: {e}"))?;
    }

    // Grab any sequence header already advertised on the current output type.
    let cached_headers = unsafe { mft.GetOutputCurrentType(out_stream_id) }
        .ok()
        .and_then(|mt| extract_sequence_header(&mt))
        .unwrap_or_default();

    Ok(ActivatedMft {
        mft,
        event_gen,
        in_stream_id,
        out_stream_id,
        d3d11_bound,
        friendly_name,
        vendor,
        cached_headers,
        tuning,
    })
}

#[allow(clippy::too_many_arguments)]
fn set_output_media_type(
    mft: &IMFTransform,
    out_stream_id: u32,
    codec: VideoCodec,
    subtype: GUID,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_kbps: u32,
) -> Result<(), String> {
    let build = |with_profile: bool| -> Result<IMFMediaType, String> {
        // SAFETY: creating and populating Media Foundation output type.
        let out_type: IMFMediaType =
            unsafe { MFCreateMediaType() }.map_err(|e| format!("MFCreateMediaType(out): {e}"))?;
        unsafe {
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("SetGUID major: {e}"))?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &subtype)
                .map_err(|e| format!("SetGUID subtype: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate_kbps.saturating_mul(1000))
                .map_err(|e| format!("SetUINT32 bitrate: {e}"))?;
            out_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| format!("SetUINT32 interlace: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64_pair(width, height))
                .map_err(|e| format!("SetUINT64 frame size: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64_pair(fps.max(1), 1))
                .map_err(|e| format!("SetUINT64 frame rate: {e}"))?;
            out_type
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64_pair(1, 1))
                .map_err(|e| format!("SetUINT64 PAR: {e}"))?;
            set_bt709_attributes(&out_type);
            if with_profile {
                match codec {
                    VideoCodec::H264 => {
                        let _ = out_type
                            .SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32);
                    }
                    VideoCodec::Hevc => {
                        let _ = out_type.SetUINT32(
                            &MF_MT_MPEG2_PROFILE,
                            eAVEncH265VProfile_Main_420_8.0 as u32,
                        );
                    }
                    VideoCodec::Av1 => {}
                }
            }
        }
        Ok(out_type)
    };

    let primary = build(true)?;
    // SAFETY: setting negotiated output type on MFT.
    if unsafe { mft.SetOutputType(out_stream_id, &primary, 0) }.is_ok() {
        return Ok(());
    }
    let fallback = build(false)?;
    // SAFETY: retry without explicit profile attribute if driver prefers default profile.
    unsafe { mft.SetOutputType(out_stream_id, &fallback, 0) }
        .map_err(|e| format!("MFT SetOutputType: {e}"))
}

fn set_input_media_type(
    mft: &IMFTransform,
    in_stream_id: u32,
    width: u32,
    height: u32,
    fps: u32,
) -> Result<(), String> {
    // First try using the MFT's own enumerated NV12 input media type template.
    for idx in 0..16u32 {
        // SAFETY: querying available input media types sequentially.
        let Ok(candidate) = (unsafe { mft.GetInputAvailableType(in_stream_id, idx) }) else {
            break;
        };
        // SAFETY: inspecting subtype GUID of candidate input type.
        if unsafe { candidate.GetGUID(&MF_MT_SUBTYPE) }.ok() == Some(MFVideoFormat_NV12) {
            // SAFETY: populating geometry/timing attributes on driver's NV12 template.
            unsafe {
                let _ = candidate
                    .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32);
                let _ = candidate.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64_pair(width, height));
                let _ = candidate.SetUINT64(&MF_MT_FRAME_RATE, pack_u64_pair(fps.max(1), 1));
                let _ = candidate.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64_pair(1, 1));
                set_bt709_attributes(&candidate);
                if mft.SetInputType(in_stream_id, &candidate, 0).is_ok() {
                    return Ok(());
                }
            }
        }
    }

    // Fallback: construct NV12 input media type explicitly.
    // SAFETY: creating and configuring Media Foundation NV12 input type.
    let in_type: IMFMediaType =
        unsafe { MFCreateMediaType() }.map_err(|e| format!("MFCreateMediaType(in): {e}"))?;
    unsafe {
        in_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| format!("SetGUID in major: {e}"))?;
        in_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
            .map_err(|e| format!("SetGUID in NV12: {e}"))?;
        in_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| format!("SetUINT32 in interlace: {e}"))?;
        in_type
            .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64_pair(width, height))
            .map_err(|e| format!("SetUINT64 in size: {e}"))?;
        in_type
            .SetUINT64(&MF_MT_FRAME_RATE, pack_u64_pair(fps.max(1), 1))
            .map_err(|e| format!("SetUINT64 in fps: {e}"))?;
        in_type
            .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64_pair(1, 1))
            .map_err(|e| format!("SetUINT64 in PAR: {e}"))?;
        set_bt709_attributes(&in_type);
        mft.SetInputType(in_stream_id, &in_type, 0)
            .map_err(|e| format!("MFT SetInputType: {e}"))?;
    }
    Ok(())
}

fn set_bt709_attributes(mt: &IMFMediaType) {
    // SAFETY: best-effort colorimetry attributes on a valid media type.
    unsafe {
        let _ = mt.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
        let _ = mt.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
        let _ = mt.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
        let _ = mt.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
    }
}

/// Full-range sRGB desktop in, BT.709 limited-range NV12 out.
fn set_video_processor_bt709(
    video_context: &ID3D11VideoContext,
    video_proc: &ID3D11VideoProcessor,
) {
    if let Ok(ctx1) = video_context.cast::<ID3D11VideoContext1>() {
        // SAFETY: setting color spaces on a valid video processor owned by this context's device.
        unsafe {
            ctx1.VideoProcessorSetStreamColorSpace1(
                video_proc,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            ctx1.VideoProcessorSetOutputColorSpace1(
                video_proc,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
        }
        return;
    }
    // Bitfield: Usage:1, RGB_Range:1, YCbCr_Matrix:1, YCbCr_xvYCC:1, Nominal_Range:2.
    let input = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
    let output = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
        _bitfield: (1 << 2) | (1 << 4),
    };
    // SAFETY: setting color spaces on a valid video processor with stack-allocated descriptors.
    unsafe {
        video_context.VideoProcessorSetStreamColorSpace(video_proc, 0, &input);
        video_context.VideoProcessorSetOutputColorSpace(video_proc, &output);
    }
}
