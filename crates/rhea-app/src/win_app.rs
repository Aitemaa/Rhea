//! Native pure-Rust Windows 10/11 Win32 window, DWM theme sync, `RegisterHotKey`, and Named Pipe IPC.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use rhea_core::config::default_config_path;
use rhea_core::{
    AppState, HotkeyBinding, HotkeyConfig, HotkeyKey, HotkeyModifiers, HotkeySlot, Palette,
    RecorderMode, RheaConfig, ThemeMode, UiAction, diag,
};
use rhea_encode::{CaptureEngine, probe_hardware};
use rhea_ui::{DEFAULT_HEIGHT, DEFAULT_WIDTH, FrameLayout, SliderKind, render_ui};
use tiny_skia::Pixmap;
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, DIB_RGB_COLORS, EndPaint, InvalidateRect,
    PAINTSTRUCT, SetDIBitsToDevice,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows::Win32::System::Power::{
    HPOWERNOTIFY, RegisterSuspendResumeNotification, UnregisterSuspendResumeNotification,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, ReleaseCapture, SetCapture,
    UnregisterHotKey, VK_BACK, VK_CONTROL, VK_DELETE, VK_ESCAPE, VK_F1, VK_LCONTROL, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GetClientRect, GetMessageW, IDC_ARROW, KillTimer, LoadCursorW, MSG,
    PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND,
    PostMessageW, PostQuitMessage, RegisterClassW, SW_MINIMIZE, SW_SHOW, SetTimer, ShowWindow,
    TranslateMessage, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_DPICHANGED,
    WM_ENDSESSION, WM_HOTKEY, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WM_POWERBROADCAST, WM_RBUTTONDOWN, WM_SETTINGCHANGE, WM_SIZE,
    WM_SYSKEYDOWN, WM_TIMER, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use crate::debug_report;
use crate::theme_os::detect_os_theme;

const PIPE_NAME: PCWSTR = w!("\\\\.\\pipe\\rhea-ipc");
const TIMER_TELEMETRY: usize = 1;
const HOTKEY_ARM: i32 = 1;
const HOTKEY_RECORD: i32 = 2;
const HOTKEY_SAVE: i32 = 3;
const HOTKEY_MIC: i32 = 4;

const WM_IPC_CMD: u32 = WM_APP + 10;
const IPC_CMD_SAVE: usize = 1;
const IPC_CMD_RECORD: usize = 2;
const IPC_CMD_ARM: usize = 3;
const IPC_CMD_QUIT: usize = 4;

fn to_wide_z(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

pub fn send_ipc_command(cmd: &str) -> Result<String, String> {
    // SAFETY: opening existing named pipe owned by running Rhea instance.
    let handle = unsafe {
        CreateFileW(
            PIPE_NAME,
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(|e| format!("Rhea is not running: {e}"))?;

    let mut written = 0u32;
    // SAFETY: writing command slice into valid pipe handle.
    let write_res = unsafe { WriteFile(handle, Some(cmd.as_bytes()), Some(&mut written), None) };
    let mut buf = [0u8; 512];
    let mut read = 0u32;
    // SAFETY: reading short reply from pipe.
    let _ = unsafe { ReadFile(handle, Some(&mut buf), Some(&mut read), None) };
    // SAFETY: closing pipe handle.
    let _ = unsafe { windows::Win32::Foundation::CloseHandle(handle) };

    write_res.map_err(|e| format!("IPC write failed: {e}"))?;
    Ok(String::from_utf8_lossy(&buf[..read as usize]).into_owned())
}

struct WinState {
    hwnd: HWND,
    state: AppState,
    engine: CaptureEngine,
    layout: FrameLayout,
    pixmap: Option<Pixmap>,
    dib_bgra: Vec<u8>,
    hover: Option<(f32, f32)>,
    active_slider: Option<SliderKind>,
    dpi: u32,
}

enum DeferredWinAction {
    OpenPath(PathBuf),
    DestroyWindow(HWND),
    SetCapture(HWND),
    ReleaseCapture,
}

thread_local! {
    static WIN_APP: RefCell<Option<WinState>> = const { RefCell::new(None) };
}

impl WinState {
    fn scale(&self) -> f32 {
        (self.dpi as f32 / 96.0).clamp(1.0, 4.0)
    }

    fn sync_hotkeys(&mut self) {
        self.state.hotkey_error =
            register_configured_hotkeys(self.hwnd, &self.state.config.hotkeys);
    }

    fn save_config(&self) {
        let path = default_config_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, self.state.config.to_toml());
    }

    fn sync_dwm_theme(&self) {
        let pal = Palette::for_mode(self.state.theme);
        let dark: u32 = u32::from(self.state.theme == ThemeMode::Dark);
        let caption = COLORREF(pal.panel.to_colorref());
        let border = COLORREF(pal.line.to_colorref());
        let text = COLORREF(pal.text.to_colorref());
        // SAFETY: `self.hwnd` is a valid top-level window handle and pointers match attribute sizes.
        unsafe {
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_CAPTION_COLOR,
                (&caption as *const COLORREF).cast(),
                std::mem::size_of::<COLORREF>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_BORDER_COLOR,
                (&border as *const COLORREF).cast(),
                std::mem::size_of::<COLORREF>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_TEXT_COLOR,
                (&text as *const COLORREF).cast(),
                std::mem::size_of::<COLORREF>() as u32,
            );
        }
    }

    fn invalidate(&self) {
        // SAFETY: invalidating our window client area for repaint.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn update_timer(&self) {
        // SAFETY: 0% idle CPU when disarmed by killing the telemetry timer; 250 ms refresh while active.
        unsafe {
            if self.state.mode.is_active() {
                SetTimer(Some(self.hwnd), TIMER_TELEMETRY, 250, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_TELEMETRY);
            }
        }
    }

    fn handle_system_sleep(&mut self) {
        if self.engine.stop_for_sleep() {
            self.sync_from_engine();
            self.update_timer();
            self.invalidate();
        }
    }

    fn sync_from_engine(&mut self) {
        let (mode, stats, clips) = self.engine.snapshot_ui();
        let was_active = self.state.mode.is_active();
        self.state.mode = mode;
        self.state.stats.fps = stats.fps;
        self.state.stats.dropped_frames = stats.dropped_frames;
        self.state.stats.buffer_used_bytes = stats.buffer_used_bytes;
        self.state.stats.buffer_cap_bytes = stats.buffer_cap_bytes;
        self.state.stats.buffer_duration_secs = stats.buffer_duration_secs;
        self.state.stats.recording_elapsed_secs = stats.recording_elapsed_secs;
        self.state.stats.last_status_message = stats.last_status_message;
        if stats.active_vendor != rhea_core::GpuVendor::Other(0) {
            self.state.stats.active_vendor = stats.active_vendor;
            self.state.stats.active_encoder_label = stats.active_encoder_label;
            self.state.stats.zero_copy = stats.zero_copy;
        }
        self.state.recent_clips = clips;
        if was_active && !self.state.mode.is_active() {
            self.update_timer();
        }
    }

    fn apply_slider_volume(&mut self, kind: SliderKind, pct: u8, persist: bool) {
        let clamped = pct.min(RheaConfig::MAX_AUDIO_VOLUME_PCT);
        let changed = match kind {
            SliderKind::DesktopVolume => self.state.config.desktop_volume_pct != clamped,
            SliderKind::MicVolume => self.state.config.mic_volume_pct != clamped,
        };
        if changed {
            self.state.apply_action(kind.action(clamped));
            self.engine.set_audio_volumes(
                self.state.config.desktop_volume_pct,
                self.state.config.mic_volume_pct,
            );
            if persist {
                self.save_config();
            }
            self.invalidate();
        } else if persist {
            self.save_config();
        }
    }

    fn step_slider_volume(&mut self, kind: SliderKind, delta: i16) {
        let cur = match kind {
            SliderKind::DesktopVolume => self.state.config.desktop_volume_pct as i16,
            SliderKind::MicVolume => self.state.config.mic_volume_pct as i16,
        };
        let next = (cur + delta).clamp(0, RheaConfig::MAX_AUDIO_VOLUME_PCT as i16) as u8;
        self.apply_slider_volume(kind, next, true);
    }

    fn handle_action(&mut self, action: UiAction) -> Option<DeferredWinAction> {
        match action {
            UiAction::ToggleArm => {
                let next = if self.state.mode == RecorderMode::Armed {
                    RecorderMode::Idle
                } else {
                    RecorderMode::Armed
                };
                self.state.stats.last_status_message = None;
                self.engine.set_mode(next);
                self.state.mode = next;
                self.update_timer();
                self.invalidate();
            }
            UiAction::SaveReplay => {
                match self.engine.save_replay() {
                    Ok(path) => {
                        self.state.stats.last_status_message = Some(format!(
                            "Saved {}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        ));
                    }
                    Err(e) => self.state.stats.last_status_message = Some(e),
                }
                self.sync_from_engine();
                self.invalidate();
            }
            UiAction::ToggleRecord => {
                let next = if self.state.mode == RecorderMode::Recording {
                    RecorderMode::Idle
                } else {
                    RecorderMode::Recording
                };
                self.state.stats.last_status_message = None;
                self.engine.set_mode(next);
                self.state.mode = next;
                self.update_timer();
                self.invalidate();
            }
            UiAction::OpenClipsFolder => {
                let dir = self.state.config.output_dir.clone();
                let _ = std::fs::create_dir_all(&dir);
                return Some(DeferredWinAction::OpenPath(dir));
            }
            UiAction::SaveDebugReport => {
                self.state.apply_action(UiAction::SaveDebugReport);
                self.invalidate();
                match debug_report::save(&self.state.config, &self.state.probe) {
                    Ok(path) => {
                        self.state.stats.last_status_message = Some(format!(
                            "Saved {}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        ));
                        return Some(DeferredWinAction::OpenPath(debug_report::log_dir()));
                    }
                    Err(e) => self.state.stats.last_status_message = Some(e),
                }
            }
            UiAction::OpenClip(idx) => {
                if let Some(clip) = self.state.recent_clips.get(idx) {
                    return Some(DeferredWinAction::OpenPath(clip.path.clone()));
                }
            }
            UiAction::DeleteClip(idx) => {
                if let Some(clip) = self.state.recent_clips.get(idx).cloned() {
                    let _ = std::fs::remove_file(&clip.path);
                    self.state.recent_clips =
                        rhea_encode::scan_recent_clips(&self.state.config.output_dir);
                    self.invalidate();
                }
            }
            UiAction::SetDesktopVolumePct(pct) => {
                self.apply_slider_volume(SliderKind::DesktopVolume, pct, true);
            }
            UiAction::SetMicVolumePct(pct) => {
                self.apply_slider_volume(SliderKind::MicVolume, pct, true);
            }
            UiAction::ToggleShortcuts => {
                let was_capturing = self.state.recording_hotkey.is_some();
                self.state.apply_action(UiAction::ToggleShortcuts);
                if was_capturing && self.state.recording_hotkey.is_none() {
                    self.sync_hotkeys();
                }
                self.invalidate();
            }
            UiAction::StartHotkeyCapture(slot) => {
                self.state.apply_action(UiAction::StartHotkeyCapture(slot));
                if self.state.recording_hotkey.is_some() {
                    unregister_all_hotkeys(self.hwnd);
                } else {
                    self.sync_hotkeys();
                }
                self.invalidate();
            }
            UiAction::CancelHotkeyCapture => {
                if self.state.recording_hotkey.is_some() || self.state.hotkey_error.is_some() {
                    let was_capturing = self.state.recording_hotkey.is_some();
                    self.state.apply_action(UiAction::CancelHotkeyCapture);
                    if was_capturing {
                        self.sync_hotkeys();
                    }
                    self.invalidate();
                }
            }
            UiAction::SetHotkey(slot, binding) => {
                self.state.apply_action(UiAction::SetHotkey(slot, binding));
                self.save_config();
                self.sync_hotkeys();
                self.invalidate();
            }
            UiAction::ResetHotkeys => {
                self.state.apply_action(UiAction::ResetHotkeys);
                self.save_config();
                self.sync_hotkeys();
                self.invalidate();
            }
            UiAction::Quit => {
                self.engine.shutdown();
                return Some(DeferredWinAction::DestroyWindow(self.hwnd));
            }
            other => {
                let theme_changed = matches!(other, UiAction::ToggleTheme);
                self.state.apply_action(other);
                diag::set_debug(self.state.config.debug_mode);
                self.engine.update_config(self.state.config.clone());
                self.save_config();
                if theme_changed {
                    self.sync_dwm_theme();
                }
                self.invalidate();
            }
        }
        None
    }

    fn paint(&mut self) {
        let mut ps = PAINTSTRUCT::default();
        // SAFETY: `BeginPaint` paired with `EndPaint` inside `WM_PAINT`.
        let hdc = unsafe { BeginPaint(self.hwnd, &mut ps) };
        let mut rc = RECT::default();
        // SAFETY: querying current client area dimensions.
        let _ = unsafe { GetClientRect(self.hwnd, &mut rc) };
        let phys_w = (rc.right - rc.left).max(1) as u32;
        let phys_h = (rc.bottom - rc.top).max(1) as u32;
        let scale = self.scale();

        let needs_alloc = self
            .pixmap
            .as_ref()
            .is_none_or(|p| p.width() != phys_w || p.height() != phys_h);
        if needs_alloc {
            self.pixmap = Pixmap::new(phys_w, phys_h);
        }

        if let Some(pixmap) = self.pixmap.as_mut() {
            self.layout = render_ui(pixmap, &self.state, scale, self.hover);
            let src = pixmap.data();
            self.dib_bgra.resize(src.len(), 0);
            for (d, s) in self
                .dib_bgra
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src.as_chunks::<4>().0.iter())
            {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: phys_w as i32,
                    biHeight: -(phys_h as i32), // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            // SAFETY: `dib_bgra` contains `phys_w * phys_h * 4` bytes matching `bmi`.
            unsafe {
                SetDIBitsToDevice(
                    hdc,
                    0,
                    0,
                    phys_w,
                    phys_h,
                    0,
                    0,
                    0,
                    phys_h,
                    self.dib_bgra.as_ptr().cast(),
                    &bmi,
                    DIB_RGB_COLORS,
                );
            }
        }

        // SAFETY: paired with `BeginPaint`.
        unsafe {
            let _ = EndPaint(self.hwnd, &ps);
        }
    }
}

fn unregister_all_hotkeys(hwnd: HWND) {
    // SAFETY: unregistering our own window global hotkeys if present.
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ARM);
        let _ = UnregisterHotKey(Some(hwnd), HOTKEY_RECORD);
        let _ = UnregisterHotKey(Some(hwnd), HOTKEY_SAVE);
        let _ = UnregisterHotKey(Some(hwnd), HOTKEY_MIC);
    }
}

fn register_configured_hotkeys(hwnd: HWND, hotkeys: &HotkeyConfig) -> Option<String> {
    unregister_all_hotkeys(hwnd);
    let slots = [
        (HOTKEY_ARM, HotkeySlot::ToggleArm),
        (HOTKEY_RECORD, HotkeySlot::ToggleRecord),
        (HOTKEY_SAVE, HotkeySlot::SaveReplay),
        (HOTKEY_MIC, HotkeySlot::ToggleMic),
    ];
    let mut failed: Vec<String> = Vec::new();
    for (id, slot) in slots {
        if let Some(binding) = hotkeys.get(slot) {
            let mods = HOT_KEY_MODIFIERS(binding.to_win32_mods()) | MOD_NOREPEAT;
            // SAFETY: registering standard anti-cheat-safe Win32 global hotkey.
            if unsafe { RegisterHotKey(Some(hwnd), id, mods, binding.to_win32_vk()) }.is_err() {
                failed.push(binding.format_label());
            }
        }
    }
    if failed.is_empty() {
        None
    } else {
        Some(format!("In use by another app: {}", failed.join(", ")))
    }
}

fn is_modifier_vk(vk: u16) -> bool {
    matches!(
        vk,
        x if x == VK_SHIFT.0
            || x == VK_LSHIFT.0
            || x == VK_RSHIFT.0
            || x == VK_CONTROL.0
            || x == VK_LCONTROL.0
            || x == VK_RCONTROL.0
            || x == VK_MENU.0
            || x == VK_LMENU.0
            || x == VK_RMENU.0
            || x == VK_LWIN.0
            || x == VK_RWIN.0
    )
}

fn open_path_win(path: PathBuf) {
    // Run `ShellExecuteW` on a dedicated STA COM worker thread so opening a clip or folder
    // never blocks the UI thread or pumps re-entrant messages into `wnd_proc`.
    std::thread::spawn(move || {
        let wide = to_wide_z(path.as_os_str());
        // SAFETY: STA COM is initialized for this worker thread (as required for shell
        // extensions and modern media players) and balanced with `CoUninitialize`.
        unsafe {
            let com_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOW,
            );
            if com_hr.is_ok() {
                CoUninitialize();
            }
        }
    });
}

fn run_deferred(deferred: Option<DeferredWinAction>) {
    match deferred {
        Some(DeferredWinAction::OpenPath(path)) => open_path_win(path),
        Some(DeferredWinAction::DestroyWindow(hwnd)) => {
            // SAFETY: destroying our own top-level window after releasing `WIN_APP`.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        Some(DeferredWinAction::SetCapture(hwnd)) => {
            // SAFETY: capturing mouse during slider drag after releasing `WIN_APP`.
            unsafe {
                let _ = SetCapture(hwnd);
            }
        }
        Some(DeferredWinAction::ReleaseCapture) => {
            // SAFETY: releasing mouse capture after slider drag ends.
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        None => {}
    }
}

pub fn run_win_gui(
    theme: ThemeMode,
    config: RheaConfig,
    start_minimized: bool,
    previous_run_crashed: bool,
) -> Result<(), String> {
    // SAFETY: retrieving current module handle.
    let hinstance =
        unsafe { GetModuleHandleW(None) }.map_err(|e| format!("GetModuleHandleW: {e}"))?;
    let class_name = w!("RheaMainWindow");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        lpszClassName: class_name,
        ..Default::default()
    };
    // SAFETY: registering Win32 window class once at startup.
    unsafe { RegisterClassW(&wc) };

    let mut rect = RECT {
        left: 0,
        top: 0,
        right: DEFAULT_WIDTH as i32,
        bottom: DEFAULT_HEIGHT as i32,
    };
    // SAFETY: calculating outer window dimensions for 96 DPI client area.
    let _ = unsafe {
        AdjustWindowRectExForDpi(
            &mut rect,
            WS_OVERLAPPEDWINDOW,
            false,
            Default::default(),
            96,
        )
    };

    // SAFETY: creating main Win32 overlapped window.
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            class_name,
            w!("Rhea Reel"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW: {e}"))?;

    // SAFETY: querying per-monitor DPI for created window.
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);

    let probe = probe_hardware();
    let mut engine = CaptureEngine::new(config.clone(), &probe);
    let mut state = AppState::new(theme, config, probe);
    state.previous_run_crashed = previous_run_crashed;
    state.recent_clips = rhea_encode::scan_recent_clips(&state.config.output_dir);
    if start_minimized || state.config.start_armed {
        engine.set_mode(RecorderMode::Armed);
        state.mode = RecorderMode::Armed;
    }

    let mut win_state = WinState {
        hwnd,
        state,
        engine,
        layout: FrameLayout::default(),
        pixmap: None,
        dib_bgra: Vec::new(),
        hover: None,
        active_slider: None,
        dpi,
    };
    // Register anti-cheat-safe global hotkeys from user config (zero WH_KEYBOARD_LL hooks).
    win_state.sync_hotkeys();
    win_state.sync_dwm_theme();
    win_state.update_timer();

    WIN_APP.with(|cell| {
        *cell.borrow_mut() = Some(win_state);
    });

    // Register for both classic S3 sleep and Modern Standby (S0ix) suspend/resume broadcasts.
    // SAFETY: `hwnd` is a valid top-level window handle; handle is unregistered before exit.
    let power_notify: Option<HPOWERNOTIFY> =
        unsafe { RegisterSuspendResumeNotification(HANDLE(hwnd.0), DEVICE_NOTIFY_WINDOW_HANDLE) }
            .ok();

    // Spawn Named Pipe IPC server thread for `rhea save` / `rhea quit`.
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || ipc_pipe_loop(hwnd_raw));

    // SAFETY: showing window (or minimized if requested).
    unsafe {
        let _ = ShowWindow(
            hwnd,
            if start_minimized {
                SW_MINIMIZE
            } else {
                SW_SHOW
            },
        );
    }

    let mut msg = MSG::default();
    // SAFETY: standard Win32 blocking message loop (0% idle CPU).
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    if let Some(handle) = power_notify {
        // SAFETY: unregistering suspend/resume notification registered above.
        unsafe {
            let _ = UnregisterSuspendResumeNotification(handle);
        }
    }
    unregister_all_hotkeys(hwnd);

    let app = WIN_APP.with(|cell| cell.borrow_mut().take());
    if let Some(mut s) = app {
        s.engine.shutdown();
    }
    Ok(())
}

fn ipc_pipe_loop(hwnd_raw: usize) {
    let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
    loop {
        // SAFETY: creating single-instance named pipe server instance.
        let pipe = unsafe {
            CreateNamedPipeW(
                PIPE_NAME,
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                4,
                512,
                512,
                0,
                None,
            )
        };
        if pipe.is_invalid() {
            return;
        }
        // SAFETY: waiting for an IPC client to connect.
        let _ = unsafe { ConnectNamedPipe(pipe, None) };
        let mut buf = [0u8; 128];
        let mut read = 0u32;
        // SAFETY: reading IPC command string.
        if unsafe { ReadFile(pipe, Some(&mut buf), Some(&mut read), None) }.is_ok() {
            let cmd = String::from_utf8_lossy(&buf[..read as usize])
                .trim()
                .to_string();
            let code = match cmd.as_str() {
                "save" => Some(IPC_CMD_SAVE),
                "record" => Some(IPC_CMD_RECORD),
                "toggle-replay" | "replay" | "toggle-arm" | "arm" => Some(IPC_CMD_ARM),
                "quit" => Some(IPC_CMD_QUIT),
                _ => None,
            };
            let reply = if let Some(c) = code {
                // SAFETY: posting custom message to main UI thread.
                let _ = unsafe { PostMessageW(Some(hwnd), WM_IPC_CMD, WPARAM(c), LPARAM(0)) };
                b"ok\n".as_slice()
            } else {
                b"unknown\n".as_slice()
            };
            let mut written = 0u32;
            // SAFETY: writing reply back to IPC client.
            let _ = unsafe { WriteFile(pipe, Some(reply), Some(&mut written), None) };
            let should_exit = code == Some(IPC_CMD_QUIT);
            // SAFETY: disconnecting and closing pipe instance.
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
                let _ = windows::Win32::Foundation::CloseHandle(pipe);
            }
            if should_exit {
                return;
            }
        } else {
            // SAFETY: closing pipe instance on read failure.
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(pipe);
            }
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            let painted = WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.paint();
                    true
                } else {
                    false
                }
            });
            if painted {
                LRESULT(0)
            } else {
                // SAFETY: validate update region if re-entered while `WIN_APP` is borrowed.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_SIZE => {
            WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.invalidate();
                }
            });
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.dpi = new_dpi.max(96);
                    app.invalidate();
                }
            });
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.state.theme = detect_os_theme();
                    app.sync_dwm_theme();
                    app.invalidate();
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let px = (lparam.0 & 0xFFFF) as i16 as f32;
            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    let s = app.scale();
                    let lx = px / s;
                    let ly = py / s;
                    app.hover = Some((lx, ly));
                    if let Some(kind) = app.active_slider
                        && let Some(slider) = app.layout.slider(kind)
                    {
                        let pct = slider.value_at_x(lx);
                        app.apply_slider_volume(kind, pct, false);
                    }
                    app.invalidate();
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let px = (lparam.0 & 0xFFFF) as i16 as f32;
            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let deferred = WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    let s = app.scale();
                    let lx = px / s;
                    let ly = py / s;
                    if let Some(slider) = app.layout.hit_slider(lx, ly) {
                        app.active_slider = Some(slider.kind);
                        let pct = slider.value_at_x(lx);
                        app.apply_slider_volume(slider.kind, pct, false);
                        return Some(DeferredWinAction::SetCapture(app.hwnd));
                    }
                    if let Some(action) = app.layout.hit_test(lx, ly) {
                        return app.handle_action(action);
                    }
                }
                None
            });
            run_deferred(deferred);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let deferred = WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                    && app.active_slider.take().is_some()
                {
                    app.save_config();
                    app.invalidate();
                    return Some(DeferredWinAction::ReleaseCapture);
                }
                None
            });
            run_deferred(deferred);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                    && app.active_slider.take().is_some()
                {
                    app.save_config();
                    app.invalidate();
                }
            });
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let px = (lparam.0 & 0xFFFF) as i16 as f32;
            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    let s = app.scale();
                    if let Some(slider) = app.layout.hit_slider(px / s, py / s) {
                        app.apply_slider_volume(slider.kind, 100, true);
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as u16) as i16;
            if delta != 0 {
                WIN_APP.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut()
                        && let Some(app) = guard.as_mut()
                        && let Some((hx, hy)) = app.hover
                        && let Some(slider) = app.layout.hit_slider(hx, hy)
                    {
                        let step = if delta > 0 { 5 } else { -5 };
                        app.step_slider_volume(slider.kind, step);
                    }
                });
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u16;
            // SAFETY: querying modifier key state synchronously in key event.
            let mods = unsafe {
                HotkeyModifiers {
                    ctrl: GetKeyState(VK_CONTROL.0 as i32) < 0,
                    alt: GetKeyState(VK_MENU.0 as i32) < 0,
                    shift: GetKeyState(VK_SHIFT.0 as i32) < 0,
                    win: GetKeyState(VK_LWIN.0 as i32) < 0 || GetKeyState(VK_RWIN.0 as i32) < 0,
                }
            };
            let (handled, deferred) = WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    if let Some(slot) = app.state.recording_hotkey {
                        if vk == VK_ESCAPE.0 {
                            return (true, app.handle_action(UiAction::CancelHotkeyCapture));
                        }
                        if (vk == VK_BACK.0 || vk == VK_DELETE.0) && mods.is_empty() {
                            return (true, app.handle_action(UiAction::SetHotkey(slot, None)));
                        }
                        if is_modifier_vk(vk) {
                            return (true, None);
                        }
                        if let Some(key) = HotkeyKey::from_win32_vk(vk) {
                            let binding = HotkeyBinding::new(mods, key);
                            if binding.is_valid_global() {
                                return (
                                    true,
                                    app.handle_action(UiAction::SetHotkey(slot, Some(binding))),
                                );
                            }
                            app.state.hotkey_error =
                                Some("Add Ctrl, Alt, or Win for typing keys".into());
                            app.invalidate();
                        }
                        return (true, None);
                    }

                    if msg == WM_SYSKEYDOWN {
                        return (false, None);
                    }

                    let action = match vk {
                        x if x == VK_ESCAPE.0 => {
                            if app.state.show_shortcuts {
                                Some(UiAction::ToggleShortcuts)
                            } else {
                                Some(UiAction::Quit)
                            }
                        }
                        x if x == VK_SPACE.0 => Some(UiAction::ToggleArm),
                        x if x == b'S' as u16 => Some(UiAction::SaveReplay),
                        x if x == b'R' as u16 => Some(UiAction::ToggleRecord),
                        x if x == b'M' as u16 => Some(UiAction::ToggleMicAudio),
                        x if x == b'O' as u16 => Some(UiAction::OpenClipsFolder),
                        x if x == VK_F1.0 => Some(UiAction::ToggleShortcuts),
                        x if x == b'Q' as u16 && mods.ctrl => Some(UiAction::Quit),
                        x if x == b'W' as u16 && mods.ctrl => Some(UiAction::Quit),
                        _ => None,
                    };
                    if let Some(act) = action {
                        return (true, app.handle_action(act));
                    }
                    return (true, None);
                }
                (msg != WM_SYSKEYDOWN, None)
            });
            run_deferred(deferred);
            if handled {
                LRESULT(0)
            } else {
                // SAFETY: preserve default system keys (e.g. Alt+F4) when not capturing.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_CHAR => {
            if matches!(u8::try_from(wparam.0), Ok(b'?' | b'/')) {
                let deferred = WIN_APP.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut()
                        && let Some(app) = guard.as_mut()
                        && app.state.recording_hotkey.is_none()
                    {
                        return app.handle_action(UiAction::ToggleShortcuts);
                    }
                    None
                });
                run_deferred(deferred);
            }
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            let deferred = WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                    && app.state.recording_hotkey.is_some()
                {
                    return app.handle_action(UiAction::CancelHotkeyCapture);
                }
                None
            });
            run_deferred(deferred);
            LRESULT(0)
        }
        WM_HOTKEY => {
            let id = wparam.0 as i32;
            let deferred = WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    return match id {
                        HOTKEY_ARM => app.handle_action(UiAction::ToggleArm),
                        HOTKEY_RECORD => app.handle_action(UiAction::ToggleRecord),
                        HOTKEY_SAVE => app.handle_action(UiAction::SaveReplay),
                        HOTKEY_MIC => app.handle_action(UiAction::ToggleMicAudio),
                        _ => None,
                    };
                }
                None
            });
            run_deferred(deferred);
            LRESULT(0)
        }
        WM_IPC_CMD => {
            let deferred = WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    return match wparam.0 {
                        IPC_CMD_SAVE => app.handle_action(UiAction::SaveReplay),
                        IPC_CMD_RECORD => app.handle_action(UiAction::ToggleRecord),
                        IPC_CMD_ARM => app.handle_action(UiAction::ToggleArm),
                        IPC_CMD_QUIT => app.handle_action(UiAction::Quit),
                        _ => None,
                    };
                }
                None
            });
            run_deferred(deferred);
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            let event = wparam.0 as u32;
            match event {
                PBT_APMSUSPEND
                | PBT_APMRESUMEAUTOMATIC
                | PBT_APMRESUMESUSPEND
                | PBT_APMRESUMECRITICAL => {
                    WIN_APP.with(|cell| {
                        if let Ok(mut guard) = cell.try_borrow_mut()
                            && let Some(app) = guard.as_mut()
                        {
                            app.handle_system_sleep();
                        }
                    });
                    // Win32 requires returning TRUE (1) for handled `WM_POWERBROADCAST` events.
                    LRESULT(1)
                }
                _ => {
                    // SAFETY: forwarding unhandled power broadcast events to default procedure.
                    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
                }
            }
        }
        WM_TIMER => {
            WIN_APP.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.sync_from_engine();
                    app.invalidate();
                }
            });
            LRESULT(0)
        }
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                WIN_APP.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut()
                        && let Some(app) = guard.as_mut()
                    {
                        app.engine.shutdown();
                    }
                });
                diag::finish();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // SAFETY: destroying window on close.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: terminating UI message loop.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => {
            // SAFETY: forwarding unhandled messages to default Win32 procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}
