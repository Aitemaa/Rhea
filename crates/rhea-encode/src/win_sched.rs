//! Best-effort Windows scheduling priority so capture keeps its cadence behind a fullscreen game.

use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_SCHEDULINGPRIORITYCLASS_ABOVE_NORMAL, D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH,
    D3DKMTSetProcessSchedulingPriorityClass,
};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::Threading::{
    AVRT_PRIORITY_HIGH, AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
    AvSetMmThreadPriority, GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
    PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetProcessInformation,
};
use windows::core::{Interface, PCWSTR};

const MAX_GPU_THREAD_PRIORITY: i32 = 7;

/// Registers the current thread with MMCSS until dropped on the same thread.
pub struct MmcssGuard {
    handle: Option<HANDLE>,
}

impl MmcssGuard {
    pub fn new(task: PCWSTR) -> Self {
        let mut index = 0u32;
        // SAFETY: `task` is a static null-terminated string and `index` outlives the call.
        let handle = unsafe { AvSetMmThreadCharacteristicsW(task, &mut index) }.ok();
        if let Some(h) = handle {
            // SAFETY: `h` is the live MMCSS handle returned above.
            let _ = unsafe { AvSetMmThreadPriority(h, AVRT_PRIORITY_HIGH) };
        }
        Self { handle }
    }

    pub fn is_active(&self) -> bool {
        self.handle.is_some()
    }
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            // SAFETY: reverting the registration made by this thread in `new`.
            let _ = unsafe { AvRevertMmThreadCharacteristics(h) };
        }
    }
}

/// Windows 11 throttles CPU speed and timer resolution of processes whose window is hidden.
pub fn disable_background_throttling() -> bool {
    let speed = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
    // Windows 10 rejects the timer-resolution bit, so retry without it.
    opt_out_of_throttling(speed | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION)
        || opt_out_of_throttling(speed)
}

fn opt_out_of_throttling(control_mask: u32) -> bool {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: control_mask,
        StateMask: 0,
    };
    // SAFETY: `state` matches the size and class passed, and targets our own process.
    unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    }
    .is_ok()
}

/// Lets the small capture blit run ahead of a game that saturates the GPU.
pub fn raise_gpu_priority(device: &ID3D11Device) -> String {
    let class = [
        (D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH, "high"),
        (D3DKMT_SCHEDULINGPRIORITYCLASS_ABOVE_NORMAL, "above-normal"),
    ]
    .into_iter()
    .find(|(class, _)| {
        // SAFETY: adjusting the GPU scheduling class of our own process only.
        unsafe { D3DKMTSetProcessSchedulingPriorityClass(GetCurrentProcess(), *class) }.is_ok()
    })
    .map_or("normal", |(_, label)| label);

    let thread = device
        .cast::<IDXGIDevice>()
        // SAFETY: valid DXGI device for the live D3D11 device.
        .and_then(|d| unsafe { d.SetGPUThreadPriority(MAX_GPU_THREAD_PRIORITY) })
        .is_ok();
    format!("gpu_class={class} gpu_thread_raised={thread}")
}
