//! Windows 10/11 multi-GPU hardware probe and zero-copy DXGI + D3D11 + Media Foundation MFT pipeline
//! supporting NVIDIA (NVENC), AMD (VCN/AMF), and Intel Arc / QuickSync (QSV).

use std::ptr;

use karec_core::{
    DisplayInfo, EncodeBackend, EncodedPacket, GpuAdapter, GpuVendor, HardwareEncoderInfo,
    ProbeReport, TrackKind, VideoCodec,
};
use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_VIDEO_ENCODER, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
    D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11CreateDevice,
    ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D, ID3D11VideoContext,
    ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1,
    IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_AVG_BITRATE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_VERSION, MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFSTARTUP_LITE, MFShutdown, MFStartup,
    MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_HEVC,
    MFVideoFormat_NV12, MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::{GUID, Interface};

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
                        name: format!("{dev_name} ({width}x{height})"),
                        width,
                        height,
                        refresh_hz: 60,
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
        let friendly = read_mft_friendly_name(&activate)
            .unwrap_or_else(|| format!("Hardware {} MFT", codec.label()));
        let vendor = GpuVendor::from_name_hint(&friendly);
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

fn read_mft_friendly_name(activate: &IMFActivate) -> Option<String> {
    let mut len = 0u32;
    // SAFETY: querying string attribute length on valid `IMFActivate`.
    unsafe { activate.GetStringLength(&MFT_FRIENDLY_NAME_Attribute) }
        .ok()
        .map(|l| len = l)?;
    let mut buf = vec![0u16; (len as usize) + 1];
    // SAFETY: `buf` has length `len + 1`.
    unsafe { activate.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None) }.ok()?;
    Some(decode_utf16_z(&buf))
}

/// Zero-copy Windows capture + hardware encode session:
/// `IDXGIOutputDuplication` -> `D3D11VideoProcessor (BGRA->NV12)` -> `Hardware MFT (NVENC/AMF/QSV)`.
pub struct WindowsCaptureSession {
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    dupl: IDXGIOutputDuplication,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    video_enum: ID3D11VideoProcessorEnumerator,
    video_proc: ID3D11VideoProcessor,
    nv12_tex: ID3D11Texture2D,
    nv12_out_view: ID3D11VideoProcessorOutputView,
    _dxgi_mgr: IMFDXGIDeviceManager,
    mft: IMFTransform,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    frame_index: u64,
}

impl WindowsCaptureSession {
    pub fn start(
        codec: VideoCodec,
        preferred_adapter_id: Option<&str>,
        target_width: u32,
        target_height: u32,
        fps: u32,
        bitrate_kbps: u32,
    ) -> Result<Self, String> {
        // SAFETY: initialize COM & MF on capture thread.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // SAFETY: `MFStartup` is ref-counted by Windows.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }
            .map_err(|e| format!("MFStartup failed: {e}"))?;

        // SAFETY: standard DXGI factory creation.
        let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }
            .map_err(|e| format!("CreateDXGIFactory1 failed: {e}"))?;

        let (adapter, output1, src_w, src_h) =
            find_adapter_and_output(&factory, preferred_adapter_id)?;
        let out_w = (target_width.min(src_w) & !1).max(64);
        let out_h = (target_height.min(src_h) & !1).max(64);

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

        // SAFETY: creating DXGI desktop duplication session (zero DLL injection).
        let dupl = unsafe { output1.DuplicateOutput(&device) }
            .map_err(|e| format!("DXGI DuplicateOutput failed: {e}"))?;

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

        let nv12_desc = D3D11_TEXTURE2D_DESC {
            Width: out_w,
            Height: out_h,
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
        // SAFETY: allocating NV12 surface in GPU VRAM.
        unsafe { device.CreateTexture2D(&nv12_desc, None, Some(&mut nv12_tex)) }
            .map_err(|e| format!("CreateTexture2D(NV12): {e}"))?;
        let nv12_tex = nv12_tex.ok_or_else(|| "NV12 texture missing".to_string())?;

        let pov_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: windows::Win32::Graphics::Direct3D11::D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut nv12_out_view: Option<ID3D11VideoProcessorOutputView> = None;
        // SAFETY: binding NV12 texture as video processor output view.
        unsafe {
            video_device.CreateVideoProcessorOutputView(
                &nv12_tex,
                &video_enum,
                &pov_desc,
                Some(&mut nv12_out_view),
            )
        }
        .map_err(|e| format!("CreateVideoProcessorOutputView: {e}"))?;
        let nv12_out_view = nv12_out_view.ok_or_else(|| "NV12 output view missing".to_string())?;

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

        let mft = activate_hw_encoder(codec, &dxgi_mgr, out_w, out_h, fps, bitrate_kbps)?;

        Ok(Self {
            _device: device,
            context,
            dupl,
            video_device,
            video_context,
            video_enum,
            video_proc,
            nv12_tex,
            nv12_out_view,
            _dxgi_mgr: dxgi_mgr,
            mft,
            width: out_w,
            height: out_h,
            fps: fps.max(1),
            frame_index: 0,
        })
    }

    /// Acquires the latest screen texture, converts `BGRA -> NV12` on GPU, feeds the Hardware MFT,
    /// and drains any produced encoded packets.
    pub fn step(&mut self, timeout_ms: u32) -> Result<Vec<EncodedPacket>, String> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        // SAFETY: acquiring next desktop duplication frame with timeout.
        let hr = unsafe {
            self.dupl
                .AcquireNextFrame(timeout_ms, &mut info, &mut resource)
        };
        if let Err(err) = hr {
            if err.code() == DXGI_ERROR_WAIT_TIMEOUT {
                return Ok(Vec::new());
            }
            return Err(format!("AcquireNextFrame: {err}"));
        }

        let res_result = (|| -> Result<(), String> {
            let res = resource.ok_or_else(|| "missing desktop resource".to_string())?;
            let bgra_tex: ID3D11Texture2D = res
                .cast()
                .map_err(|e| format!("resource to ID3D11Texture2D: {e}"))?;

            let piv_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: windows::Win32::Graphics::Direct3D11::D3D11_TEX2D_VPIV {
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

            let stream = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: std::mem::ManuallyDrop::new(in_view),
                ..Default::default()
            }];

            // SAFETY: executing GPU-only BGRA -> NV12 color conversion + scaling.
            let blt_res = unsafe {
                self.video_context.VideoProcessorBlt(
                    &self.video_proc,
                    &self.nv12_out_view,
                    0,
                    &stream,
                )
            };
            // Drop input view held in ManuallyDrop.
            let mut stream = stream;
            // SAFETY: releasing the COM reference placed into `ManuallyDrop` above.
            unsafe { std::mem::ManuallyDrop::drop(&mut stream[0].pInputSurface) };
            blt_res.map_err(|e| format!("VideoProcessorBlt: {e}"))?;

            // SAFETY: flush GPU work before submitting DXGI surface to MFT.
            unsafe { self.context.Flush() };
            Ok(())
        })();

        // SAFETY: always release DXGI frame even on error.
        let _ = unsafe { self.dupl.ReleaseFrame() };
        res_result?;

        // Submit zero-copy D3D11 NV12 texture into Hardware MFT.
        let frame_dur_100ns = 10_000_000i64 / self.fps as i64;
        let pts_100ns = (self.frame_index as i64) * frame_dur_100ns;
        self.frame_index += 1;

        // SAFETY: wrapping GPU `nv12_tex` in an `IMFDXGIBuffer` (zero CPU readback).
        let buf: IMFMediaBuffer =
            unsafe { MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &self.nv12_tex, 0, false) }
                .map_err(|e| format!("MFCreateDXGISurfaceBuffer: {e}"))?;
        // SAFETY: creating Media Foundation sample wrapping our GPU buffer.
        let sample: IMFSample =
            unsafe { MFCreateSample() }.map_err(|e| format!("MFCreateSample: {e}"))?;
        // SAFETY: attaching buffer and timestamps to sample.
        unsafe {
            sample
                .AddBuffer(&buf)
                .map_err(|e| format!("AddBuffer: {e}"))?;
            sample
                .SetSampleTime(pts_100ns)
                .map_err(|e| format!("SetSampleTime: {e}"))?;
            sample
                .SetSampleDuration(frame_dur_100ns)
                .map_err(|e| format!("SetSampleDuration: {e}"))?;
            let _ = self.mft.ProcessInput(0, &sample, 0);
        }

        self.drain_output()
    }

    fn drain_output(&mut self) -> Result<Vec<EncodedPacket>, String> {
        let mut packets = Vec::new();
        loop {
            // SAFETY: querying MFT output stream requirements.
            let info = unsafe { self.mft.GetOutputStreamInfo(0) }
                .map_err(|e| format!("GetOutputStreamInfo: {e}"))?;
            let alloc_size = info.cbSize.max(256 * 1024);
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

            let mut out_bufs = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(Some(out_sample)),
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
                if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT
                    || err.code() == MF_E_TRANSFORM_STREAM_CHANGE
                {
                    break;
                }
                return Err(format!("MFT ProcessOutput: {err}"));
            }

            if let Some(sample) = produced
                && let Ok(contig) = unsafe { sample.ConvertToContiguousBuffer() }
            {
                let mut ptr_data: *mut u8 = ptr::null_mut();
                let mut cur_len = 0u32;
                // SAFETY: locking MF memory buffer to copy out compressed elementary bitstream.
                if unsafe { contig.Lock(&mut ptr_data, None, Some(&mut cur_len)) }.is_ok() {
                    let bytes = if !ptr_data.is_null() && cur_len > 0 {
                        // SAFETY: `ptr_data` is valid for `cur_len` bytes until `Unlock`.
                        unsafe { std::slice::from_raw_parts(ptr_data, cur_len as usize) }.to_vec()
                    } else {
                        Vec::new()
                    };
                    // SAFETY: balanced with `Lock`.
                    let _ = unsafe { contig.Unlock() };

                    if !bytes.is_empty() {
                        // SAFETY: reading sample timestamp metadata.
                        let pts_us =
                            (unsafe { sample.GetSampleTime() }.unwrap_or(0).max(0) / 10) as u64;
                        let dur_us = (unsafe { sample.GetSampleDuration() }
                            .unwrap_or(10_000_000 / self.fps as i64)
                            .max(10)
                            / 10) as u32;
                        let is_key = contains_idr_or_clean_point(&bytes);
                        packets.push(EncodedPacket {
                            track: TrackKind::Video,
                            pts_us,
                            dts_us: pts_us,
                            duration_us: dur_us,
                            is_keyframe: is_key,
                            data: bytes,
                        });
                    }
                }
            }
        }
        Ok(packets)
    }
}

impl Drop for WindowsCaptureSession {
    fn drop(&mut self) {
        // SAFETY: flushing MFT and shutting down MF reference count cleanly.
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = MFShutdown();
        }
    }
}

fn contains_idr_or_clean_point(annex_b: &[u8]) -> bool {
    for nal in karec_mux::split_annex_b(annex_b) {
        if let Some(&first) = nal.first() {
            let h264_type = first & 0x1F;
            let hevc_type = (first >> 1) & 0x3F;
            if h264_type == 5 || h264_type == 7 || hevc_type == 19 || hevc_type == 20 {
                return true;
            }
        }
    }
    false
}

fn find_adapter_and_output(
    factory: &IDXGIFactory1,
    preferred_adapter_id: Option<&str>,
) -> Result<(IDXGIAdapter1, IDXGIOutput1, u32, u32), String> {
    let mut fallback = None;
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
        let aid = luid_to_id(desc.AdapterLuid);
        // SAFETY: checking primary output 0 on this adapter.
        if let Ok(out) = unsafe { adapter.EnumOutputs(0) }
            && let Ok(out1) = out.cast::<IDXGIOutput1>()
            && let Ok(odesc) = unsafe { out.GetDesc() }
        {
            let w = (odesc.DesktopCoordinates.right - odesc.DesktopCoordinates.left).max(1) as u32;
            let h = (odesc.DesktopCoordinates.bottom - odesc.DesktopCoordinates.top).max(1) as u32;
            if preferred_adapter_id == Some(aid.as_str()) {
                return Ok((adapter, out1, w, h));
            }
            if fallback.is_none() {
                fallback = Some((adapter, out1, w, h));
            }
        }
    }
    fallback.ok_or_else(|| "No DXGI adapter with an attached display output found".to_string())
}

fn activate_hw_encoder(
    codec: VideoCodec,
    dxgi_mgr: &IMFDXGIDeviceManager,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_kbps: u32,
) -> Result<IMFTransform, String> {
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
    let mut chosen: Option<IMFTransform> = None;
    for slot in slice.iter_mut() {
        if let Some(act) = slot.take()
            && chosen.is_none()
            // SAFETY: activating hardware encoder COM object.
            && let Ok(mft) = unsafe { act.ActivateObject::<IMFTransform>() }
        {
            chosen = Some(mft);
        }
    }
    // SAFETY: freeing `MFTEnumEx` array buffer.
    unsafe { CoTaskMemFree(Some(activates_ptr.cast())) };

    let mft = chosen.ok_or_else(|| "Failed to activate Hardware MFT".to_string())?;

    // Bind D3D11 DXGI manager for zero-copy VRAM encoding.
    let mgr_raw = dxgi_mgr.as_raw() as usize;
    // SAFETY: `MFT_MESSAGE_SET_D3D_MANAGER` takes the raw `IMFDXGIDeviceManager` pointer value.
    let _ = unsafe { mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr_raw) };

    // Configure Output Media Type (H.264 / HEVC / AV1).
    // SAFETY: creating and configuring Media Foundation output type.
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
        mft.SetOutputType(0, &out_type, 0)
            .map_err(|e| format!("MFT SetOutputType: {e}"))?;
    }

    // Configure Input Media Type (NV12).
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
        mft.SetInputType(0, &in_type, 0)
            .map_err(|e| format!("MFT SetInputType: {e}"))?;

        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
    }

    Ok(mft)
}
