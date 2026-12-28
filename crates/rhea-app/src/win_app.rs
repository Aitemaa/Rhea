//! Native pure-Rust Windows 10/11 Win32 window, DWM theme sync, `RegisterHotKey`, and Named Pipe IPC.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rhea_core::{
    HotkeyConfig, HotkeyKey, HotkeyModifiers, HotkeySlot, Palette, RecorderMode, RheaConfig,
    ThemeMode, UiAction, diag,
};
use rhea_encode::probe_hardware;
use rhea_ui::{
    Cursor, DEFAULT_HEIGHT, DEFAULT_WIDTH, InputEvent, Key, MIN_HEIGHT, MIN_WIDTH, Mods, render_ui,
};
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
    GetFocus, GetKeyState, HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, ReleaseCapture,
    SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, UnregisterHotKey, VK_BACK, VK_CONTROL,
    VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME, VK_LCONTROL, VK_LEFT, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU,
    VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GetClientRect, GetMessageW, HTCLIENT, IDC_ARROW, IDC_IBEAM, IDC_SIZEWE,
    KillTimer, LoadCursorW, MINMAXINFO, MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL,
    PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, PostMessageW, PostQuitMessage, RegisterClassW,
    SW_MINIMIZE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetCursor, SetTimer,
    SetWindowPos, ShowWindow, TranslateMessage, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE,
    WM_DESTROY, WM_DPICHANGED, WM_ENDSESSION, WM_GETMINMAXINFO, WM_HOTKEY, WM_KEYDOWN,
    WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_POWERBROADCAST, WM_RBUTTONDOWN, WM_SETCURSOR, WM_SETFOCUS, WM_SETTINGCHANGE, WM_SIZE,
    WM_SYSKEYDOWN, WM_TIMER, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use crate::app::{App, CapturePress, Effect};
use crate::desktop_win::{self, DESKTOP};
use crate::theme_os::detect_os_theme;

const PIPE_NAME: PCWSTR = w!("\\\\.\\pipe\\rhea-ipc");
const TIMER_APP: usize = 1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const HOTKEY_ARM: i32 = 1;
const HOTKEY_RECORD: i32 = 2;
const HOTKEY_SAVE: i32 = 3;
const HOTKEY_MIC: i32 = 4;

const WM_IPC_CMD: u32 = WM_APP + 10;
/// A background job finished.
const WM_WAKE: u32 = WM_APP + 11;
const IPC_CMD_SAVE: usize = 1;
const IPC_CMD_RECORD: usize = 2;
const IPC_CMD_ARM: usize = 3;
const IPC_CMD_QUIT: usize = 4;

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
    app: App,
    pixmap: Option<Pixmap>,
    dib_bgra: Vec<u8>,
    dpi: u32,
    timer_due: Option<Instant>,
    tracking_leave: bool,
    /// First half of a character outside the basic plane, as typed by emoji pickers.
    high_surrogate: Option<u16>,
}

thread_local! {
    static WIN_APP: RefCell<Option<WinState>> = const { RefCell::new(None) };
}

/// Runs `event` on the window state, then whatever it asked for once the state is free again,
/// because those calls can send messages straight back to `wnd_proc`.
fn with_window<T>(event: impl FnOnce(&mut WinState) -> T) -> Option<T> {
    let (result, hwnd, effects) = WIN_APP.with(|cell| {
        let mut guard = cell.try_borrow_mut().ok()?;
        let window = guard.as_mut()?;
        let result = event(window);
        Some((result, window.hwnd, window.after_event()))
    })?;
    for effect in effects {
        match effect {
            Effect::CopyFile(path) => {
                if let Err(e) = desktop_win::copy_file(hwnd, &path) {
                    copy_failed(&e.message());
                }
            }
            Effect::Quit => {
                // SAFETY: destroying our own top-level window after releasing `WIN_APP`.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
            Effect::HotkeysChanged | Effect::ThemeChanged => {}
        }
    }
    Some(result)
}

fn copy_failed(reason: &str) {
    WIN_APP.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut()
            && let Some(window) = guard.as_mut()
        {
            window.app.state.just_copied = None;
            window
                .app
                .report(format!("The clip could not be copied: {reason}"));
            window.invalidate();
        }
    });
}

impl WinState {
    fn scale(&self) -> f32 {
        (self.dpi as f32 / 96.0).clamp(1.0, 4.0)
    }

    /// Mouse position in logical pixels from a message's `lparam`.
    fn point(&self, lparam: LPARAM) -> (f32, f32) {
        let x = (lparam.0 & 0xFFFF) as i16 as f32;
        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
        (x / self.scale(), y / self.scale())
    }

    /// Handles window-level effects here and returns those that must wait.
    fn after_event(&mut self) -> Vec<Effect> {
        let mut waiting = Vec::new();
        for effect in self.app.take_effects() {
            match effect {
                Effect::HotkeysChanged => self.sync_hotkeys(),
                Effect::ThemeChanged => self.sync_dwm_theme(),
                Effect::CopyFile(_) | Effect::Quit => waiting.push(effect),
            }
        }
        if std::mem::take(&mut self.app.dirty) {
            self.invalidate();
        }
        self.schedule_timer();
        waiting
    }

    fn sync_hotkeys(&mut self) {
        if self.app.state.recording_hotkey.is_some() {
            unregister_all_hotkeys(self.hwnd);
        } else {
            self.app.state.hotkey_error =
                register_configured_hotkeys(self.hwnd, &self.app.state.config.hotkeys);
        }
        self.app.dirty = true;
    }

    fn schedule_timer(&mut self) {
        let now = Instant::now();
        let Some(wait) = self.app.next_wakeup(now) else {
            if self.timer_due.take().is_some() {
                // SAFETY: stopping our own window timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_APP);
                }
            }
            return;
        };
        let due = now + wait;
        if self.timer_due.is_none_or(|at| due < at) {
            self.timer_due = Some(due);
            let ms = (wait + Duration::from_micros(999)).as_millis().max(1) as u32;
            // SAFETY: starting or replacing our own window timer.
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_APP, ms, None);
            }
        }
    }

    fn timer(&mut self) {
        self.timer_due = None;
        self.app.tick(Instant::now());
        if self.app.next_wakeup(Instant::now()).is_none() {
            // SAFETY: stopping our own window timer.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_APP);
            }
        }
    }

    fn show_cursor(&self) {
        let shape = match self.app.ui.cursor() {
            Cursor::Arrow => IDC_ARROW,
            Cursor::Text => IDC_IBEAM,
            Cursor::ResizeHorizontal => IDC_SIZEWE,
        };
        // SAFETY: loading a shared system cursor, which is never freed.
        unsafe {
            if let Ok(cursor) = LoadCursorW(None, shape) {
                SetCursor(Some(cursor));
            }
        }
    }

    fn mouse_move(&mut self, lparam: LPARAM) {
        if !self.tracking_leave {
            let mut request = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: asking for one `WM_MOUSELEAVE` for our own window.
            self.tracking_leave = unsafe { TrackMouseEvent(&mut request) }.is_ok();
        }
        let (x, y) = self.point(lparam);
        self.app.input(InputEvent::PointerMove(x, y));
        self.show_cursor();
    }

    /// Returns whether the key was used, so system keys such as Alt+F4 keep working.
    fn key_down(&mut self, vk: u16, system: bool, repeated: bool) -> bool {
        // SAFETY: reading modifier state that belongs to the message being handled.
        let mods = unsafe {
            HotkeyModifiers {
                ctrl: GetKeyState(VK_CONTROL.0 as i32) < 0,
                alt: GetKeyState(VK_MENU.0 as i32) < 0,
                shift: GetKeyState(VK_SHIFT.0 as i32) < 0,
                win: GetKeyState(VK_LWIN.0 as i32) < 0 || GetKeyState(VK_RWIN.0 as i32) < 0,
            }
        };
        if self.app.state.recording_hotkey.is_some() {
            let press = if vk == VK_ESCAPE.0 {
                Some(CapturePress::Cancel)
            } else if (vk == VK_BACK.0 || vk == VK_DELETE.0) && mods.is_empty() {
                Some(CapturePress::Erase)
            } else if is_modifier_vk(vk) {
                None
            } else {
                HotkeyKey::from_win32_vk(vk).map(|key| CapturePress::Key(key, mods))
            };
            if let Some(press) = press {
                self.app.capture_key(press);
            }
            return true;
        }
        if system {
            return false;
        }
        if let Some(key) = key_for(vk) {
            // AltGr arrives as Ctrl+Alt and types a character.
            let mods = Mods {
                ctrl: mods.ctrl && !mods.alt,
                shift: mods.shift,
                other: mods.alt || mods.win,
            };
            self.app.key(key, mods, repeated);
        }
        true
    }

    fn char_typed(&mut self, unit: u16) {
        let high = self.high_surrogate.take();
        if (0xD800..0xDC00).contains(&unit) {
            self.high_surrogate = Some(unit);
            return;
        }
        let units: Vec<u16> = high.into_iter().chain([unit]).collect();
        for ch in char::decode_utf16(units).flatten() {
            if !ch.is_control() && self.app.state.recording_hotkey.is_none() {
                self.app.input(InputEvent::Text(ch));
            }
        }
    }

    fn sync_dwm_theme(&self) {
        let pal = Palette::for_mode(self.app.state.theme);
        let dark: u32 = u32::from(self.app.state.theme == ThemeMode::Dark);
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
            render_ui(pixmap, &self.app.state, &mut self.app.ui, scale);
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
        Some(format!(
            "Another app already uses {}.",
            failed.join(" and ")
        ))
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

fn key_for(vk: u16) -> Option<Key> {
    let named = [
        (VK_RETURN, Key::Enter),
        (VK_ESCAPE, Key::Escape),
        (VK_TAB, Key::Tab),
        (VK_SPACE, Key::Space),
        (VK_BACK, Key::Backspace),
        (VK_DELETE, Key::Delete),
        (VK_LEFT, Key::Left),
        (VK_RIGHT, Key::Right),
        (VK_UP, Key::Up),
        (VK_DOWN, Key::Down),
        (VK_HOME, Key::Home),
        (VK_END, Key::End),
        (VK_PRIOR, Key::PageUp),
        (VK_NEXT, Key::PageDown),
        (VK_F1, Key::F1),
    ];
    let letter = || {
        u8::try_from(vk)
            .ok()
            .filter(u8::is_ascii_uppercase)
            .map(|b| Key::Letter(char::from(b.to_ascii_lowercase())))
    };
    named
        .iter()
        .find(|(k, _)| k.0 == vk)
        .map(|(_, key)| *key)
        .or_else(letter)
}

/// Outer window size for a client area given in logical pixels.
fn window_size(width: u32, height: u32, dpi: u32) -> (i32, i32) {
    let px = |v: u32| (v * dpi / 96) as i32;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: px(width),
        bottom: px(height),
    };
    // SAFETY: only fills in the local `rect`.
    let _ = unsafe {
        AdjustWindowRectExForDpi(
            &mut rect,
            WS_OVERLAPPEDWINDOW,
            false,
            Default::default(),
            dpi,
        )
    };
    (rect.right - rect.left, rect.bottom - rect.top)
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

    let (width, height) = window_size(DEFAULT_WIDTH, DEFAULT_HEIGHT, 96);
    // SAFETY: creating main Win32 overlapped window.
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            class_name,
            w!("Rhea Reel"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            width,
            height,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW: {e}"))?;

    // SAFETY: querying per-monitor DPI for created window.
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);

    if dpi != 96 {
        let (width, height) = window_size(DEFAULT_WIDTH, DEFAULT_HEIGHT, dpi);
        // SAFETY: resizing our own window to the same logical size at its real DPI.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                width,
                height,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    desktop_win::set_main_window(hwnd);

    let hwnd_raw = hwnd.0 as usize;
    let wake = Arc::new(move || {
        let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
        // SAFETY: posting to our window; fails harmlessly once it is gone.
        let _ = unsafe { PostMessageW(Some(hwnd), WM_WAKE, WPARAM(0), LPARAM(0)) };
    });
    let mut app = App::new(theme, config, probe_hardware(), DESKTOP, wake);
    app.state.previous_run_crashed = previous_run_crashed;
    if start_minimized || app.state.config.start_armed {
        app.set_mode(RecorderMode::Armed);
    }

    let mut win_state = WinState {
        hwnd,
        app,
        pixmap: None,
        dib_bgra: Vec::new(),
        dpi,
        timer_due: None,
        tracking_leave: false,
        high_surrogate: None,
    };
    // Register anti-cheat-safe global hotkeys from user config (zero WH_KEYBOARD_LL hooks).
    win_state.sync_hotkeys();
    if let Some(problem) = win_state.app.state.hotkey_error.clone() {
        win_state.app.report(format!(
            "{problem} You can change them in Settings, Shortcuts."
        ));
    }
    win_state.sync_dwm_theme();
    // SAFETY: the window may have gained focus before there was any state to tell.
    if unsafe { GetFocus() } == hwnd {
        win_state.app.set_focused(true);
    }

    WIN_APP.with(|cell| {
        *cell.borrow_mut() = Some(win_state);
    });
    with_window(|_| ());

    // Register for both classic S3 sleep and Modern Standby (S0ix) suspend/resume broadcasts.
    // SAFETY: `hwnd` is a valid top-level window handle; handle is unregistered before exit.
    let power_notify: Option<HPOWERNOTIFY> =
        unsafe { RegisterSuspendResumeNotification(HANDLE(hwnd.0), DEVICE_NOTIFY_WINDOW_HANDLE) }
            .ok();

    // Spawn Named Pipe IPC server thread for `rhea save` / `rhea quit`.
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
    if let Some(mut window) = app {
        window.app.shut_down();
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
            with_window(|w| w.app.dirty = true);
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            // SAFETY: `lparam` points to the `MINMAXINFO` this message asks us to fill in.
            unsafe {
                let dpi = GetDpiForWindow(hwnd).max(96);
                let (width, height) = window_size(MIN_WIDTH, MIN_HEIGHT, dpi);
                if let Some(info) = (lparam.0 as *mut MINMAXINFO).as_mut() {
                    info.ptMinTrackSize.x = width;
                    info.ptMinTrackSize.y = height;
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            with_window(|w| {
                w.dpi = new_dpi.max(96);
                w.app.dirty = true;
            });
            // SAFETY: `lparam` points to the window rectangle Windows suggests for the new DPI.
            unsafe {
                if let Some(rect) = (lparam.0 as *const RECT).as_ref() {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            with_window(|w| w.app.os_theme_changed(detect_os_theme()));
            LRESULT(0)
        }
        WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => {
            with_window(|w| w.show_cursor());
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            with_window(|w| w.mouse_move(lparam));
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with_window(|w| {
                w.tracking_leave = false;
                w.app.input(InputEvent::PointerLeave);
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            // SAFETY: keeps mouse messages coming while the button is held outside the window.
            unsafe { SetCapture(hwnd) };
            with_window(|w| {
                let (x, y) = w.point(lparam);
                w.app.input(InputEvent::PointerDown(x, y));
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            with_window(|w| w.app.input(InputEvent::PointerUp));
            // SAFETY: ends the capture started on `WM_LBUTTONDOWN`.
            unsafe {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_window(|w| w.app.input(InputEvent::PointerCancel));
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            with_window(|w| {
                let (x, y) = w.point(lparam);
                w.app.input(InputEvent::PointerReset(x, y));
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = f32::from(((wparam.0 >> 16) & 0xFFFF) as u16 as i16);
            with_window(|w| w.app.input(InputEvent::Wheel(-delta * 0.5)));
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let system = msg == WM_SYSKEYDOWN;
            let repeated = lparam.0 & (1 << 30) != 0;
            let used = with_window(|w| w.key_down(wparam.0 as u16, system, repeated));
            if used.unwrap_or(!system) {
                LRESULT(0)
            } else {
                // SAFETY: preserve default system keys (e.g. Alt+F4) when not capturing.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_CHAR => {
            with_window(|w| w.char_typed(wparam.0 as u16));
            LRESULT(0)
        }
        WM_SETFOCUS => {
            with_window(|w| w.app.set_focused(true));
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            with_window(|w| w.app.set_focused(false));
            LRESULT(0)
        }
        WM_HOTKEY => {
            let slot = match wparam.0 as i32 {
                HOTKEY_ARM => Some(HotkeySlot::ToggleArm),
                HOTKEY_RECORD => Some(HotkeySlot::ToggleRecord),
                HOTKEY_SAVE => Some(HotkeySlot::SaveReplay),
                HOTKEY_MIC => Some(HotkeySlot::ToggleMic),
                _ => None,
            };
            if let Some(slot) = slot {
                with_window(|w| w.app.act(App::slot_action(slot)));
            }
            LRESULT(0)
        }
        WM_IPC_CMD => {
            let action = match wparam.0 {
                IPC_CMD_SAVE => Some(UiAction::SaveReplay(None)),
                IPC_CMD_RECORD => Some(UiAction::ToggleRecord),
                IPC_CMD_ARM => Some(UiAction::ToggleArm),
                IPC_CMD_QUIT => Some(UiAction::Quit),
                _ => None,
            };
            if let Some(action) = action {
                with_window(|w| w.app.act(action));
            }
            LRESULT(0)
        }
        WM_WAKE => {
            with_window(|w| w.app.tick(Instant::now()));
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            let event = wparam.0 as u32;
            match event {
                PBT_APMSUSPEND
                | PBT_APMRESUMEAUTOMATIC
                | PBT_APMRESUMESUSPEND
                | PBT_APMRESUMECRITICAL => {
                    with_window(|w| w.app.system_sleep());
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
            with_window(WinState::timer);
            LRESULT(0)
        }
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                with_window(|w| w.app.shut_down());
                diag::finish();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if with_window(|w| w.app.act(UiAction::Quit)).is_none() {
                // SAFETY: destroying our own window when there is no state to close first.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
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
