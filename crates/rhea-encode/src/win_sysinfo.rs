//! Windows version, GPU driver and system load readings for the debug log.

use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::{
    DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter, IDXGIAdapter3,
    IDXGIDevice,
};
use windows::Win32::System::SystemInformation::{
    GlobalMemoryStatusEx, MEMORYSTATUSEX, OSVERSIONINFOW,
};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::Interface;

pub fn windows_version() -> String {
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a correctly sized, writable version structure.
    let _ = unsafe { RtlGetVersion(&mut info) };
    format!(
        "{}.{}.{}",
        info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber
    )
}

pub fn driver_version(adapter: &IDXGIAdapter) -> String {
    // SAFETY: querying the user-mode driver version of a live adapter.
    match unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) } {
        Ok(v) => format!(
            "{}.{}.{}.{}",
            (v >> 48) & 0xFFFF,
            (v >> 32) & 0xFFFF,
            (v >> 16) & 0xFFFF,
            v & 0xFFFF
        ),
        Err(_) => "unknown".into(),
    }
}

/// Reports whole-system CPU and memory load plus this app's video memory budget.
pub struct SystemMonitor {
    last: Option<(u64, u64)>,
}

impl SystemMonitor {
    pub fn start() -> Self {
        Self { last: cpu_times() }
    }

    pub fn sample(&mut self, device: &ID3D11Device) -> String {
        let now = cpu_times();
        let cpu = match (self.last, now) {
            (Some((idle0, total0)), Some((idle1, total1))) if total1 > total0 => {
                let idle = idle1.saturating_sub(idle0) as f32 / (total1 - total0) as f32;
                format!("{:.0}%", (1.0 - idle).clamp(0.0, 1.0) * 100.0)
            }
            _ => "?".into(),
        };
        self.last = now;

        let mut mem = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: `mem` has its length set as required.
        let _ = unsafe { GlobalMemoryStatusEx(&mut mem) };
        let vram = video_memory_mb(device).map_or_else(
            || "?".to_string(),
            |(used, budget)| format!("{used}MB/{budget}MB"),
        );
        format!(
            "system cpu={cpu} ram={}% rhea_vram={vram}",
            mem.dwMemoryLoad
        )
    }
}

fn cpu_times() -> Option<(u64, u64)> {
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    let (mut idle, mut kernel, mut user) = Default::default();
    // SAFETY: all three outputs are valid for the duration of the call.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    Some((ticks(idle), ticks(kernel) + ticks(user)))
}

fn video_memory_mb(device: &ID3D11Device) -> Option<(u64, u64)> {
    let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    // SAFETY: querying memory usage of the adapter behind a live device.
    unsafe {
        let adapter: IDXGIAdapter3 = device
            .cast::<IDXGIDevice>()
            .ok()?
            .GetAdapter()
            .ok()?
            .cast()
            .ok()?;
        adapter
            .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
            .ok()?;
    }
    Some((info.CurrentUsage >> 20, info.Budget >> 20))
}
