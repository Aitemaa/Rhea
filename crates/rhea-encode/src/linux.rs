//! Linux Wayland / Niri display capture and multi-GPU hardware video probe
//! (NVIDIA Vulkan Video, AMD RADV/VA-API, Intel Arc ANV/VA-API) via runtime `dlopen`.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::{self, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr;

use rhea_core::{
    DisplayInfo, EncodeBackend, GpuAdapter, GpuVendor, HardwareEncoderInfo, ProbeReport, VideoCodec,
};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use wayrs_client::global::GlobalExt;
use wayrs_client::protocol::{WlBuffer, WlOutput, WlRegistry, WlShm, WlShmPool, wl_output, wl_shm};
use wayrs_client::{Connection, EventCtx, IoMode};
use wayrs_protocols::wlr_screencopy_unstable_v1::{
    ZwlrScreencopyFrameV1, ZwlrScreencopyManagerV1, zwlr_screencopy_frame_v1,
};
use wayrs_protocols::xdg_output_unstable_v1::{ZxdgOutputManagerV1, ZxdgOutputV1, zxdg_output_v1};

const RTLD_NOW: c_int = 2;
const RTLD_LOCAL: c_int = 0;

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
}

struct DynLib(*mut c_void);

impl DynLib {
    fn open(name: &str) -> Option<Self> {
        let c = CString::new(name).ok()?;
        // SAFETY: `c` is a valid NUL-terminated library name; null return is checked.
        let handle = unsafe { dlopen(c.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
        if handle.is_null() {
            None
        } else {
            Some(Self(handle))
        }
    }

    /// Looks up a symbol by NUL-terminated name.
    unsafe fn sym<T>(&self, name: &[u8]) -> Option<T> {
        debug_assert_eq!(name.last(), Some(&0));
        // SAFETY: caller ensures `T` matches the exact C function pointer ABI of `name`.
        let ptr = unsafe { dlsym(self.0, name.as_ptr().cast()) };
        if ptr.is_null() {
            None
        } else {
            // SAFETY: non-null symbol pointer cast to caller-specified function pointer type.
            Some(unsafe { std::mem::transmute_copy(&ptr) })
        }
    }
}

impl Drop for DynLib {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was returned by `dlopen` and has not yet been closed.
            unsafe {
                dlclose(self.0);
            }
        }
    }
}

// --- Vulkan minimal C ABI definitions for runtime probe ---

const VK_STRUCTURE_TYPE_APPLICATION_INFO: u32 = 0;
const VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO: u32 = 1;
const VK_API_VERSION_1_3: u32 = (1 << 22) | (3 << 12);

#[repr(C)]
struct VkApplicationInfo {
    s_type: u32,
    p_next: *const c_void,
    p_application_name: *const c_char,
    application_version: u32,
    p_engine_name: *const c_char,
    engine_version: u32,
    api_version: u32,
}

#[repr(C)]
struct VkInstanceCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    p_application_info: *const VkApplicationInfo,
    enabled_layer_count: u32,
    pp_enabled_layer_names: *const *const c_char,
    enabled_extension_count: u32,
    pp_enabled_extension_names: *const *const c_char,
}

#[repr(C)]
struct VkPhysicalDeviceProperties {
    api_version: u32,
    driver_version: u32,
    vendor_id: u32,
    device_id: u32,
    device_type: u32,
    device_name: [u8; 256],
    pipeline_cache_uuid: [u8; 16],
    _limits_and_sparse: [u8; 1024],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkExtensionProperties {
    extension_name: [u8; 256],
    spec_version: u32,
}

type VkInstance = *mut c_void;
type VkPhysicalDevice = *mut c_void;
type PfnVkCreateInstance =
    unsafe extern "C" fn(*const VkInstanceCreateInfo, *const c_void, *mut VkInstance) -> i32;
type PfnVkDestroyInstance = unsafe extern "C" fn(VkInstance, *const c_void);
type PfnVkEnumeratePhysicalDevices =
    unsafe extern "C" fn(VkInstance, *mut u32, *mut VkPhysicalDevice) -> i32;
type PfnVkGetPhysicalDeviceProperties =
    unsafe extern "C" fn(VkPhysicalDevice, *mut VkPhysicalDeviceProperties);
type PfnVkEnumerateDeviceExtensionProperties = unsafe extern "C" fn(
    VkPhysicalDevice,
    *const c_char,
    *mut u32,
    *mut VkExtensionProperties,
) -> i32;

// --- VA-API minimal C ABI definitions for runtime probe ---

const VA_STATUS_SUCCESS: i32 = 0;
const VA_PROFILE_H264_MAIN: i32 = 6;
const VA_PROFILE_H264_HIGH: i32 = 7;
const VA_PROFILE_H264_CONSTRAINED_BASELINE: i32 = 13;
const VA_PROFILE_HEVC_MAIN: i32 = 17;
const VA_PROFILE_AV1_PROFILE0: i32 = 32;
const VA_ENTRYPOINT_ENC_SLICE: i32 = 6;
const VA_ENTRYPOINT_ENC_SLICE_LP: i32 = 8;

type VaDisplay = *mut c_void;
type PfnVaGetDisplayDrm = unsafe extern "C" fn(c_int) -> VaDisplay;
type PfnVaInitialize = unsafe extern "C" fn(VaDisplay, *mut c_int, *mut c_int) -> i32;
type PfnVaTerminate = unsafe extern "C" fn(VaDisplay) -> i32;
type PfnVaQueryVendorString = unsafe extern "C" fn(VaDisplay) -> *const c_char;
type PfnVaMaxNumProfiles = unsafe extern "C" fn(VaDisplay) -> c_int;
type PfnVaQueryConfigProfiles = unsafe extern "C" fn(VaDisplay, *mut i32, *mut c_int) -> i32;
type PfnVaMaxNumEntrypoints = unsafe extern "C" fn(VaDisplay) -> c_int;
type PfnVaQueryConfigEntrypoints =
    unsafe extern "C" fn(VaDisplay, i32, *mut i32, *mut c_int) -> i32;

pub fn probe_linux() -> ProbeReport {
    let mut report = ProbeReport {
        platform: "linux-x64-wayland".into(),
        ..ProbeReport::default()
    };

    // 1. Wayland display enumeration (non-fatal if headless CI)
    if let Some(displays) = probe_wayland_displays() {
        report.displays = displays;
    } else {
        report
            .notes
            .push("No active WAYLAND_DISPLAY session; display list unavailable.".into());
    }

    // 2. Vulkan Video hardware encoder probe (NVIDIA, AMD RADV, Intel Arc ANV)
    probe_vulkan_video(&mut report);

    // 3. VA-API DRM hardware encoder probe (/dev/dri/renderD* — AMD & Intel Arc/iGPU)
    probe_vaapi_drm(&mut report);

    // Associate displays with the first adapter if adapter_id wasn't set.
    if let Some(first_adapter) = report.adapters.first() {
        let aid = first_adapter.id.clone();
        for disp in &mut report.displays {
            if disp.adapter_id.is_none() {
                disp.adapter_id = Some(aid.clone());
            }
        }
    }

    report
}

fn cstr_from_buf(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).trim().to_string()
}

fn probe_vulkan_video(report: &mut ProbeReport) {
    let Some(vk) = DynLib::open("libvulkan.so.1") else {
        report
            .notes
            .push("libvulkan.so.1 not found; Vulkan Video probe skipped.".into());
        return;
    };

    // SAFETY: symbol names match Vulkan 1.0+ loader exports in `libvulkan.so.1`.
    let (
        Some(create_instance),
        Some(destroy_instance),
        Some(enum_phys),
        Some(get_props),
        Some(enum_exts),
    ) = (unsafe {
        (
            vk.sym::<PfnVkCreateInstance>(b"vkCreateInstance\0"),
            vk.sym::<PfnVkDestroyInstance>(b"vkDestroyInstance\0"),
            vk.sym::<PfnVkEnumeratePhysicalDevices>(b"vkEnumeratePhysicalDevices\0"),
            vk.sym::<PfnVkGetPhysicalDeviceProperties>(b"vkGetPhysicalDeviceProperties\0"),
            vk.sym::<PfnVkEnumerateDeviceExtensionProperties>(
                b"vkEnumerateDeviceExtensionProperties\0",
            ),
        )
    })
    else {
        return;
    };

    let app_name = c"Rhea";
    let app_info = VkApplicationInfo {
        s_type: VK_STRUCTURE_TYPE_APPLICATION_INFO,
        p_next: ptr::null(),
        p_application_name: app_name.as_ptr(),
        application_version: 1,
        p_engine_name: app_name.as_ptr(),
        engine_version: 1,
        api_version: VK_API_VERSION_1_3,
    };
    let create_info = VkInstanceCreateInfo {
        s_type: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        p_next: ptr::null(),
        flags: 0,
        p_application_info: &app_info,
        enabled_layer_count: 0,
        pp_enabled_layer_names: ptr::null(),
        enabled_extension_count: 0,
        pp_enabled_extension_names: ptr::null(),
    };

    let mut instance: VkInstance = ptr::null_mut();
    // SAFETY: `create_info` and `instance` are valid stack allocations.
    if unsafe { create_instance(&create_info, ptr::null(), &mut instance) } != 0
        || instance.is_null()
    {
        return;
    }

    let mut dev_count = 0u32;
    // SAFETY: `instance` is a valid Vulkan instance.
    if unsafe { enum_phys(instance, &mut dev_count, ptr::null_mut()) } == 0 && dev_count > 0 {
        let mut devs = vec![ptr::null_mut(); dev_count as usize];
        // SAFETY: `devs` has capacity `dev_count`.
        if unsafe { enum_phys(instance, &mut dev_count, devs.as_mut_ptr()) } == 0 {
            for (idx, &phys) in devs.iter().take(dev_count as usize).enumerate() {
                let mut props = VkPhysicalDeviceProperties {
                    api_version: 0,
                    driver_version: 0,
                    vendor_id: 0,
                    device_id: 0,
                    device_type: 0,
                    device_name: [0; 256],
                    pipeline_cache_uuid: [0; 16],
                    _limits_and_sparse: [0; 1024],
                };
                // SAFETY: `phys` is a valid physical device handle and `props` has >= 1296 bytes.
                unsafe { get_props(phys, &mut props) };

                // Skip software rasterizers (e.g., llvmpipe: device_type == 4).
                if props.device_type == 4 {
                    continue;
                }

                let vendor = GpuVendor::from_pci_id(props.vendor_id);
                let name = cstr_from_buf(&props.device_name);
                let adapter_id =
                    format!("vk-{idx}-{:04x}:{:04x}", props.vendor_id, props.device_id);

                if !report
                    .adapters
                    .iter()
                    .any(|a| a.vendor_id == props.vendor_id && a.device_id == props.device_id)
                {
                    report.adapters.push(GpuAdapter {
                        id: adapter_id.clone(),
                        name: name.clone(),
                        vendor,
                        vendor_id: props.vendor_id,
                        device_id: props.device_id,
                        vram_mb: 0,
                        driver: "Vulkan".into(),
                        drm_render_node: None,
                        has_display_output: true,
                    });
                }

                let mut ext_count = 0u32;
                // SAFETY: querying extension count for valid physical device.
                if unsafe { enum_exts(phys, ptr::null(), &mut ext_count, ptr::null_mut()) } == 0
                    && ext_count > 0
                {
                    let mut exts = vec![
                        VkExtensionProperties {
                            extension_name: [0; 256],
                            spec_version: 0,
                        };
                        ext_count as usize
                    ];
                    // SAFETY: `exts` has length `ext_count`.
                    if unsafe { enum_exts(phys, ptr::null(), &mut ext_count, exts.as_mut_ptr()) }
                        == 0
                    {
                        let mut has_h264 = false;
                        let mut has_hevc = false;
                        let mut has_av1 = false;
                        for ext in exts.iter().take(ext_count as usize) {
                            let ext_name = cstr_from_buf(&ext.extension_name);
                            match ext_name.as_str() {
                                "VK_KHR_video_encode_h264" => has_h264 = true,
                                "VK_KHR_video_encode_h265" => has_hevc = true,
                                "VK_KHR_video_encode_av1" => has_av1 = true,
                                _ => {}
                            }
                        }

                        for (supported, codec) in [
                            (has_h264, VideoCodec::H264),
                            (has_hevc, VideoCodec::Hevc),
                            (has_av1, VideoCodec::Av1),
                        ] {
                            if supported {
                                report.encoders.push(HardwareEncoderInfo {
                                    name: format!("{} Vulkan Video", vendor.engine_brand()),
                                    vendor,
                                    backend: EncodeBackend::VulkanVideo,
                                    codec,
                                    adapter_id: Some(adapter_id.clone()),
                                    zero_copy_capable: true,
                                    low_power: false,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    // SAFETY: `instance` was created by `vkCreateInstance`.
    unsafe { destroy_instance(instance, ptr::null()) };
}

fn read_hex_sysfs(path: &Path) -> Option<u32> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim().trim_start_matches("0x").trim_start_matches("0X");
    u32::from_str_radix(trimmed, 16).ok()
}

fn probe_vaapi_drm(report: &mut ProbeReport) {
    let (Some(libva), Some(libva_drm)) =
        (DynLib::open("libva.so.2"), DynLib::open("libva-drm.so.2"))
    else {
        report
            .notes
            .push("libva.so.2 / libva-drm.so.2 not found; VA-API probe skipped.".into());
        return;
    };

    // SAFETY: symbol signatures match libva 2.x ABI.
    let (
        Some(va_get_display_drm),
        Some(va_init),
        Some(va_term),
        Some(va_vendor_str),
        Some(va_max_profiles),
        Some(va_query_profiles),
        Some(va_max_eps),
        Some(va_query_eps),
    ) = (unsafe {
        (
            libva_drm.sym::<PfnVaGetDisplayDrm>(b"vaGetDisplayDRM\0"),
            libva.sym::<PfnVaInitialize>(b"vaInitialize\0"),
            libva.sym::<PfnVaTerminate>(b"vaTerminate\0"),
            libva.sym::<PfnVaQueryVendorString>(b"vaQueryVendorString\0"),
            libva.sym::<PfnVaMaxNumProfiles>(b"vaMaxNumProfiles\0"),
            libva.sym::<PfnVaQueryConfigProfiles>(b"vaQueryConfigProfiles\0"),
            libva.sym::<PfnVaMaxNumEntrypoints>(b"vaMaxNumEntrypoints\0"),
            libva.sym::<PfnVaQueryConfigEntrypoints>(b"vaQueryConfigEntrypoints\0"),
        )
    })
    else {
        return;
    };

    for idx in 128..136u32 {
        let node = format!("/dev/dri/renderD{idx}");
        let Ok(file) = OpenOptions::new().read(true).write(true).open(&node) else {
            continue;
        };

        let sys_dev = Path::new("/sys/class/drm")
            .join(format!("renderD{idx}"))
            .join("device");
        let vendor_id = read_hex_sysfs(&sys_dev.join("vendor")).unwrap_or(0);
        let device_id = read_hex_sysfs(&sys_dev.join("device")).unwrap_or(0);

        // SAFETY: `file` holds an open DRM render node fd valid for the duration of this loop.
        let dpy = unsafe { va_get_display_drm(file.as_raw_fd()) };
        if dpy.is_null() {
            continue;
        }

        let mut major = 0;
        let mut minor = 0;
        // SAFETY: `dpy` is non-null from `vaGetDisplayDRM`.
        if unsafe { va_init(dpy, &mut major, &mut minor) } != VA_STATUS_SUCCESS {
            continue;
        }

        // SAFETY: `dpy` is initialized.
        let vendor_str_ptr = unsafe { va_vendor_str(dpy) };
        let driver_str = if vendor_str_ptr.is_null() {
            format!("VA-API {major}.{minor}")
        } else {
            // SAFETY: libva returns a static NUL-terminated vendor string.
            unsafe { CStr::from_ptr(vendor_str_ptr) }
                .to_string_lossy()
                .trim()
                .to_string()
        };

        let vendor = if vendor_id != 0 {
            GpuVendor::from_pci_id(vendor_id)
        } else {
            GpuVendor::from_name_hint(&driver_str)
        };

        let adapter_id = if let Some(existing) = report
            .adapters
            .iter_mut()
            .find(|a| a.vendor_id == vendor_id && a.device_id == device_id && vendor_id != 0)
        {
            existing.drm_render_node = Some(node.clone());
            existing.id.clone()
        } else {
            let aid = format!("drm-renderD{idx}");
            report.adapters.push(GpuAdapter {
                id: aid.clone(),
                name: format!("{} ({driver_str})", vendor.short_label()),
                vendor,
                vendor_id,
                device_id,
                vram_mb: 0,
                driver: driver_str.clone(),
                drm_render_node: Some(node.clone()),
                has_display_output: true,
            });
            aid
        };

        // SAFETY: `dpy` is initialized.
        let max_prof = unsafe { va_max_profiles(dpy) }.max(0) as usize;
        let mut profiles = vec![0i32; max_prof];
        let mut num_prof = 0;
        if max_prof > 0
            // SAFETY: `profiles` has capacity `max_prof`.
            && unsafe { va_query_profiles(dpy, profiles.as_mut_ptr(), &mut num_prof) }
                == VA_STATUS_SUCCESS
        {
            // SAFETY: `dpy` is initialized.
            let max_ep = unsafe { va_max_eps(dpy) }.max(0) as usize;
            let mut eps = vec![0i32; max_ep];

            let mut found_h264 = (false, false);
            let mut found_hevc = (false, false);
            let mut found_av1 = (false, false);

            for &prof in profiles.iter().take(num_prof.max(0) as usize) {
                let target = match prof {
                    VA_PROFILE_H264_MAIN
                    | VA_PROFILE_H264_HIGH
                    | VA_PROFILE_H264_CONSTRAINED_BASELINE => Some(&mut found_h264),
                    VA_PROFILE_HEVC_MAIN => Some(&mut found_hevc),
                    VA_PROFILE_AV1_PROFILE0 => Some(&mut found_av1),
                    _ => None,
                };
                let Some(slot) = target else {
                    continue;
                };
                let mut num_ep = 0;
                if max_ep > 0
                    // SAFETY: `eps` has capacity `max_ep`.
                    && unsafe { va_query_eps(dpy, prof, eps.as_mut_ptr(), &mut num_ep) }
                        == VA_STATUS_SUCCESS
                {
                    for &ep in eps.iter().take(num_ep.max(0) as usize) {
                        if ep == VA_ENTRYPOINT_ENC_SLICE {
                            slot.0 = true;
                        } else if ep == VA_ENTRYPOINT_ENC_SLICE_LP {
                            slot.0 = true;
                            slot.1 = true;
                        }
                    }
                }
            }

            for ((supported, lp), codec) in [
                (found_h264, VideoCodec::H264),
                (found_hevc, VideoCodec::Hevc),
                (found_av1, VideoCodec::Av1),
            ] {
                if supported {
                    report.encoders.push(HardwareEncoderInfo {
                        name: format!(
                            "{} VA-API{}",
                            vendor.engine_brand(),
                            if lp { " (Low-Power)" } else { "" }
                        ),
                        vendor,
                        backend: EncodeBackend::VaApi,
                        codec,
                        adapter_id: Some(adapter_id.clone()),
                        zero_copy_capable: true,
                        low_power: lp,
                    });
                }
            }
        }

        // SAFETY: `dpy` was initialized with `vaInitialize`.
        unsafe {
            va_term(dpy);
        }
    }
}

// --- Pure-Rust Wayland Display Enumeration & Screencopy Capture ---

struct OutputEntry {
    wl_output: WlOutput,
    name: String,
    width: u32,
    height: u32,
    refresh_hz: u32,
}

struct ProbeWaylandState {
    outputs: Vec<OutputEntry>,
}

fn wl_output_cb(ctx: EventCtx<ProbeWaylandState, WlOutput>) {
    if let wl_output::Event::Mode(mode) = ctx.event
        && mode.flags.contains(wl_output::Mode::Current)
        && let Some(entry) = ctx
            .state
            .outputs
            .iter_mut()
            .find(|o| o.wl_output == ctx.proxy)
    {
        entry.width = mode.width.max(0) as u32;
        entry.height = mode.height.max(0) as u32;
        entry.refresh_hz = ((mode.refresh.max(0) as u32) + 500) / 1000;
    }
}

fn zxdg_output_cb(ctx: EventCtx<ProbeWaylandState, ZxdgOutputV1>) {
    let idx = ctx.state.outputs.iter().position(|o| o.name.is_empty());
    match ctx.event {
        zxdg_output_v1::Event::Name(name) => {
            if let Some(i) = idx {
                ctx.state.outputs[i].name = name.to_string_lossy().into_owned();
            }
        }
        zxdg_output_v1::Event::LogicalSize(sz) => {
            if let Some(last) = ctx.state.outputs.last_mut()
                && last.width == 0
            {
                last.width = sz.width.max(0) as u32;
                last.height = sz.height.max(0) as u32;
            }
        }
        _ => {}
    }
}

fn probe_wayland_displays() -> Option<Vec<DisplayInfo>> {
    let mut conn = Connection::connect().ok()?;
    let mut state = ProbeWaylandState {
        outputs: Vec::new(),
    };
    conn.blocking_roundtrip().ok()?;

    let xdg_mgr: Option<ZxdgOutputManagerV1> = conn.bind_singleton(1..=3).ok();
    let globals = conn.globals().to_vec();
    for g in globals {
        if g.is::<WlOutput>()
            && let Ok(out) = g.bind_with_cb(&mut conn, 1..=4, wl_output_cb)
        {
            state.outputs.push(OutputEntry {
                wl_output: out,
                name: String::new(),
                width: 0,
                height: 0,
                refresh_hz: 60,
            });
            if let Some(mgr) = xdg_mgr {
                let _ = mgr.get_xdg_output_with_cb(&mut conn, out, zxdg_output_cb);
            }
        }
    }

    conn.blocking_roundtrip().ok()?;
    conn.dispatch_events(&mut state);
    conn.blocking_roundtrip().ok()?;
    conn.dispatch_events(&mut state);

    let displays = state
        .outputs
        .into_iter()
        .enumerate()
        .map(|(i, o)| {
            let id = if o.name.is_empty() {
                format!("wl-output-{i}")
            } else {
                o.name.clone()
            };
            DisplayInfo {
                id: id.clone(),
                name: id,
                width: o.width.max(1280),
                height: o.height.max(720),
                refresh_hz: o.refresh_hz.max(60),
                primary: i == 0,
                adapter_id: None,
            }
        })
        .collect();
    Some(displays)
}

pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

struct ScreencopyState {
    shm: Option<WlShm>,
    shm_pool: Option<WlShmPool>,
    wl_buffer: Option<WlBuffer>,
    mem: Option<(*mut c_void, usize)>,
    width: u32,
    height: u32,
    stride: u32,
    format: Option<wl_shm::Format>,
    ready: bool,
    failed: bool,
    outputs: Vec<(WlOutput, String)>,
}

impl Drop for ScreencopyState {
    fn drop(&mut self) {
        if let Some((ptr, len)) = self.mem.take() {
            // SAFETY: `ptr` and `len` came directly from `mmap`.
            unsafe {
                let _ = munmap(ptr, len);
            }
        }
    }
}

fn screencopy_cb(ctx: EventCtx<ScreencopyState, ZwlrScreencopyFrameV1>) {
    match ctx.event {
        zwlr_screencopy_frame_v1::Event::Buffer(b) => {
            if matches!(
                b.format,
                wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888
            ) {
                ctx.state.width = b.width;
                ctx.state.height = b.height;
                ctx.state.stride = b.stride;
                ctx.state.format = Some(b.format);
            }
        }
        zwlr_screencopy_frame_v1::Event::BufferDone => {
            let (Some(shm), Some(fmt)) = (ctx.state.shm, ctx.state.format) else {
                ctx.state.failed = true;
                return;
            };
            let size = (ctx.state.stride as usize).saturating_mul(ctx.state.height as usize);
            if size == 0 {
                ctx.state.failed = true;
                return;
            }
            let Ok(fd) = memfd_create(c"rhea-capture", MemfdFlags::CLOEXEC) else {
                ctx.state.failed = true;
                return;
            };
            if rustix::fs::ftruncate(&fd, size as u64).is_err() {
                ctx.state.failed = true;
                return;
            }
            // SAFETY: mapping freshly created memfd of `size` bytes.
            let Ok(ptr) = (unsafe {
                mmap(
                    ptr::null_mut(),
                    size,
                    ProtFlags::READ | ProtFlags::WRITE,
                    MapFlags::SHARED,
                    &fd,
                    0,
                )
            }) else {
                ctx.state.failed = true;
                return;
            };
            ctx.state.mem = Some((ptr, size));
            let pool = shm.create_pool(ctx.conn, fd, size as i32);
            let buf = pool.create_buffer(
                ctx.conn,
                0,
                ctx.state.width as i32,
                ctx.state.height as i32,
                ctx.state.stride as i32,
                fmt,
            );
            ctx.proxy.copy(ctx.conn, buf);
            ctx.state.shm_pool = Some(pool);
            ctx.state.wl_buffer = Some(buf);
        }
        zwlr_screencopy_frame_v1::Event::Ready(_) => {
            ctx.state.ready = true;
        }
        zwlr_screencopy_frame_v1::Event::Failed => {
            ctx.state.failed = true;
        }
        _ => {}
    }
}

fn output_name_cb(ctx: EventCtx<ScreencopyState, WlOutput>) {
    if let wl_output::Event::Name(name) = ctx.event
        && let Some((_, slot)) = ctx.state.outputs.iter_mut().find(|(o, _)| *o == ctx.proxy)
    {
        *slot = name.to_string_lossy().into_owned();
    }
}

/// Captures a single frame of the named Wayland output, or the first one, via `zwlr_screencopy_manager_v1`.
pub fn capture_wayland_frame(display: Option<&str>) -> Option<CapturedFrame> {
    let mut conn = Connection::connect().ok()?;
    conn.blocking_roundtrip().ok()?;

    let shm: WlShm = conn.bind_singleton(1..=1).ok()?;
    let mgr: ZwlrScreencopyManagerV1 = conn.bind_singleton(1..=3).ok()?;

    let mut state = ScreencopyState {
        shm: Some(shm),
        shm_pool: None,
        wl_buffer: None,
        mem: None,
        width: 0,
        height: 0,
        stride: 0,
        format: None,
        ready: false,
        failed: false,
        outputs: Vec::new(),
    };
    for g in conn.globals().to_vec() {
        if g.is::<WlOutput>()
            && let Ok(out) = g.bind_with_cb(&mut conn, 1..=4, output_name_cb)
        {
            state.outputs.push((out, String::new()));
        }
    }
    if display.is_some() && state.outputs.len() > 1 {
        conn.blocking_roundtrip().ok()?;
        conn.dispatch_events(&mut state);
    }
    let output = state
        .outputs
        .iter()
        .find(|(_, name)| Some(name.as_str()) == display)
        .or_else(|| state.outputs.first())
        .map(|(out, _)| *out)?;

    let _registry_keep: Option<WlRegistry> = None;
    let frame = mgr.capture_output_with_cb(&mut conn, 1, output, screencopy_cb);
    conn.flush(IoMode::Blocking).ok()?;

    for _ in 0..32 {
        conn.recv_events(IoMode::Blocking).ok()?;
        conn.dispatch_events(&mut state);
        conn.flush(IoMode::Blocking).ok()?;
        if state.ready || state.failed {
            break;
        }
    }
    frame.destroy(&mut conn);
    if let Some(b) = state.wl_buffer.take() {
        b.destroy(&mut conn);
    }
    if let Some(p) = state.shm_pool.take() {
        p.destroy(&mut conn);
    }

    if !state.ready {
        return None;
    }
    let (ptr, size) = state.mem?;
    let w = state.width as usize;
    let h = state.height as usize;
    let stride = state.stride as usize;
    if stride < w * 4 || size < stride * h {
        return None;
    }

    // SAFETY: `ptr` is valid for `size` bytes and mapped from our memfd.
    let raw = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size) };
    let mut bgra = Vec::with_capacity(w * h * 4);
    for row in 0..h {
        let start = row * stride;
        bgra.extend_from_slice(&raw[start..start + w * 4]);
    }

    Some(CapturedFrame {
        width: state.width,
        height: state.height,
        bgra,
    })
}
