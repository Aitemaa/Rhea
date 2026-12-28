//! The Wayland window, its `poll(2)` loop and the control socket.

use std::ffi::c_void;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rhea_core::{HotkeyKey, HotkeyModifiers, RecorderMode, RheaConfig, ThemeMode, UiAction};
use rhea_encode::probe_hardware;
use rhea_ui::{
    Cursor, DEFAULT_HEIGHT, DEFAULT_WIDTH, InputEvent, Key, MIN_HEIGHT, MIN_WIDTH, Mods, render_ui,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use tiny_skia::Pixmap;
use wayrs_client::protocol::{
    WlBuffer, WlCompositor, WlDataDevice, WlDataDeviceManager, WlDataSource, WlKeyboard, WlPointer,
    WlSeat, WlShm, WlShmPool, WlSurface, wl_data_source, wl_keyboard, wl_pointer, wl_seat, wl_shm,
};
use wayrs_client::{Connection, EventCtx, IoMode};
use wayrs_protocols::cursor_shape_v1::{
    WpCursorShapeDeviceV1, WpCursorShapeManagerV1, wp_cursor_shape_device_v1,
};
use wayrs_protocols::fractional_scale_v1::{
    WpFractionalScaleManagerV1, WpFractionalScaleV1, wp_fractional_scale_v1,
};
use wayrs_protocols::viewporter::{WpViewport, WpViewporter};
use wayrs_protocols::xdg_decoration_unstable_v1::{
    ZxdgDecorationManagerV1, zxdg_toplevel_decoration_v1,
};
use wayrs_protocols::xdg_shell::{XdgSurface, XdgToplevel, XdgWmBase, xdg_surface, xdg_toplevel};

use crate::app::{App, CapturePress, Effect};
use crate::desktop_linux::{DESKTOP, file_uri};
use crate::linux_keys::{Keymap, Level};

const URI_LIST: &std::ffi::CStr = c"text/uri-list";
const GNOME_FILES: &std::ffi::CStr = c"x-special/gnome-copied-files";

pub fn ipc_socket_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir).join("rhea.sock");
    }
    PathBuf::from("/tmp/rhea.sock")
}

pub fn send_ipc_command(cmd: &str) -> Result<String, String> {
    let path = ipc_socket_path();
    let mut stream = UnixStream::connect(&path)
        .map_err(|e| format!("Rhea is not running ({}): {e}", path.display()))?;
    stream
        .write_all(cmd.as_bytes())
        .map_err(|e| format!("IPC write failed: {e}"))?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    Ok(reply)
}

struct ShmSlot {
    pool: WlShmPool,
    buffer: WlBuffer,
    ptr: *mut c_void,
    len: usize,
    width: u32,
    height: u32,
    busy: bool,
}

impl Drop for ShmSlot {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            // SAFETY: `ptr` and `len` come directly from `mmap`.
            unsafe {
                let _ = munmap(self.ptr, self.len);
            }
        }
    }
}

/// Copied files, offered to other apps for as long as this window owns the clipboard.
struct Clipboard {
    manager: WlDataDeviceManager,
    device: WlDataDevice,
    uri: String,
}

struct KeyRepeat {
    code: u32,
    next: Instant,
}

struct WaylandApp {
    app: App,
    logical_w: u32,
    logical_h: u32,
    scale_120: u32,
    configured: bool,
    should_quit: bool,
    keymap: Keymap,
    level: Level,
    mods: HotkeyModifiers,
    repeat: Option<KeyRepeat>,
    /// Delay before a held key repeats, and the time between repeats.
    repeat_timing: Option<(Duration, Duration)>,
    has_keyboard: bool,
    /// The latest click or key press, which the compositor wants to see when copying.
    input_serial: u32,
    pointer_serial: u32,
    cursor: Option<Cursor>,
    fine_scroll: bool,
    clipboard: Option<Clipboard>,
    shm: WlShm,
    surface: WlSurface,
    viewport: Option<WpViewport>,
    cursor_shape: Option<WpCursorShapeDeviceV1>,
    slots: [Option<ShmSlot>; 2],
    pixmap: Option<Pixmap>,
}

impl WaylandApp {
    fn scale(&self) -> f32 {
        (self.scale_120 as f32 / 120.0).clamp(1.0, 4.0)
    }

    fn input(&mut self, conn: &mut Connection<Self>, event: InputEvent) {
        self.app.input(event);
        self.after_event(conn);
    }

    fn after_event(&mut self, conn: &mut Connection<Self>) {
        for effect in self.app.take_effects() {
            match effect {
                Effect::CopyFile(path) => self.copy_file(conn, file_uri(&path)),
                Effect::Quit => self.should_quit = true,
                Effect::HotkeysChanged | Effect::ThemeChanged => {}
            }
        }
        let cursor = self.app.ui.cursor();
        if self.cursor != Some(cursor)
            && let Some(device) = self.cursor_shape
        {
            use wp_cursor_shape_device_v1::Shape;
            let shape = match cursor {
                Cursor::Arrow => Shape::Default,
                Cursor::Text => Shape::Text,
                Cursor::ResizeHorizontal => Shape::EwResize,
            };
            device.set_shape(conn, self.pointer_serial, shape);
            self.cursor = Some(cursor);
        }
    }

    fn copy_file(&mut self, conn: &mut Connection<Self>, uri: String) {
        let serial = self.input_serial;
        let Some(clipboard) = self.clipboard.as_mut() else {
            self.app
                .report("The clip could not be copied: this desktop has no clipboard.");
            return;
        };
        clipboard.uri = uri;
        let source = clipboard
            .manager
            .create_data_source_with_cb(conn, data_source_cb);
        source.offer(conn, URI_LIST.to_owned());
        source.offer(conn, GNOME_FILES.to_owned());
        clipboard.device.set_selection(conn, Some(source), serial);
    }

    fn render_and_commit(&mut self, conn: &mut Connection<Self>) {
        let scale = self.scale();
        let phys_w = ((self.logical_w as f32 * scale).round() as u32).max(1);
        let phys_h = ((self.logical_h as f32 * scale).round() as u32).max(1);

        let Some(slot_idx) = self
            .slots
            .iter()
            .position(|slot| slot.as_ref().is_none_or(|s| !s.busy))
        else {
            return;
        };

        let needs_alloc = self
            .pixmap
            .as_ref()
            .is_none_or(|p| p.width() != phys_w || p.height() != phys_h);
        if needs_alloc {
            self.pixmap = Pixmap::new(phys_w, phys_h);
        }
        let Some(pixmap) = self.pixmap.as_mut() else {
            return;
        };
        render_ui(pixmap, &self.app.state, &mut self.app.ui, scale);

        let need_slot = self.slots[slot_idx]
            .as_ref()
            .is_none_or(|s| s.width != phys_w || s.height != phys_h);
        if need_slot {
            if let Some(old) = self.slots[slot_idx].take() {
                old.buffer.destroy(conn);
                old.pool.destroy(conn);
            }
            self.slots[slot_idx] = alloc_shm_slot(conn, self.shm, phys_w, phys_h, slot_idx);
        }
        let Some(slot) = self.slots[slot_idx].as_mut() else {
            return;
        };

        // SAFETY: `slot.ptr` is mapped for `slot.len` bytes == `phys_w * phys_h * 4`.
        let dst = unsafe { std::slice::from_raw_parts_mut(slot.ptr.cast::<u8>(), slot.len) };
        for (d, s) in dst
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(pixmap.data().as_chunks::<4>().0.iter())
        {
            *d = [s[2], s[1], s[0], s[3]];
        }

        slot.busy = true;
        if let Some(vp) = self.viewport {
            vp.set_destination(conn, self.logical_w as i32, self.logical_h as i32);
        } else {
            self.surface.set_buffer_scale(conn, scale.round() as i32);
        }
        self.surface.attach(conn, Some(slot.buffer), 0, 0);
        self.surface
            .damage_buffer(conn, 0, 0, phys_w as i32, phys_h as i32);
        self.surface.commit(conn);
        self.app.dirty = false;
    }

    fn press_key(&mut self, conn: &mut Connection<Self>, code: u32, repeated: bool) {
        let Some(hotkey) = self.capture_or_hotkey(code) else {
            self.after_event(conn);
            return;
        };
        if let Some(action) = hotkey {
            if !repeated {
                self.app.act(action);
            }
            self.after_event(conn);
            return;
        }
        let mods = Mods {
            ctrl: self.mods.ctrl,
            shift: self.mods.shift,
            other: self.mods.alt || self.mods.win,
        };
        if let Some(key) = self.keymap.key(code, self.level) {
            self.app.key(key, mods, repeated);
            self.after_event(conn);
        }
        if !self.mods.ctrl
            && !mods.other
            && let Some(ch) = self.keymap.char_for(code, self.level)
        {
            self.input(conn, InputEvent::Text(ch));
        }
    }

    /// `None` when a shortcut is being recorded, else the action this key is a shortcut for.
    fn capture_or_hotkey(&mut self, code: u32) -> Option<Option<UiAction>> {
        let key = HotkeyKey::from_linux_evdev(code);
        if self.app.state.recording_hotkey.is_some() {
            let press = match self.keymap.key(code, self.level) {
                Some(Key::Escape) => Some(CapturePress::Cancel),
                Some(Key::Backspace | Key::Delete) if self.mods.is_empty() => {
                    Some(CapturePress::Erase)
                }
                _ => key
                    .filter(|_| !is_modifier_evdev(code))
                    .map(|key| CapturePress::Key(key, self.mods)),
            };
            if let Some(press) = press {
                self.app.capture_key(press);
            }
            return None;
        }
        let slot = key.and_then(|key| self.app.state.config.hotkeys.matching_slot(key, self.mods));
        Some(slot.map(App::slot_action))
    }
}

fn data_source_cb(ctx: EventCtx<WaylandApp, WlDataSource>) {
    match ctx.event {
        wl_data_source::Event::Send(request) => {
            let Some(clipboard) = &ctx.state.clipboard else {
                return;
            };
            let text = if request.mime_type.as_c_str() == GNOME_FILES {
                format!("copy\n{}", clipboard.uri)
            } else {
                format!("{}\r\n", clipboard.uri)
            };
            let _ = File::from(request.fd).write_all(text.as_bytes());
        }
        wl_data_source::Event::Cancelled => ctx.proxy.destroy(ctx.conn),
        _ => {}
    }
}

fn alloc_shm_slot(
    conn: &mut Connection<WaylandApp>,
    shm: WlShm,
    width: u32,
    height: u32,
    idx: usize,
) -> Option<ShmSlot> {
    let stride = width * 4;
    let len = (stride as usize) * (height as usize);
    let fd = memfd_create(c"rhea-ui-shm", MemfdFlags::CLOEXEC).ok()?;
    rustix::fs::ftruncate(&fd, len as u64).ok()?;
    // SAFETY: mapping freshly created memfd of `len` bytes.
    let ptr = unsafe {
        mmap(
            ptr::null_mut(),
            len,
            ProtFlags::READ | ProtFlags::WRITE,
            MapFlags::SHARED,
            &fd,
            0,
        )
    }
    .ok()?;
    let pool = shm.create_pool(conn, fd, len as i32);
    let buffer = pool.create_buffer_with_cb(
        conn,
        0,
        width as i32,
        height as i32,
        stride as i32,
        wl_shm::Format::Argb8888,
        move |ctx| {
            if let Some(s) = ctx.state.slots[idx].as_mut() {
                s.busy = false;
            }
        },
    );
    Some(ShmSlot {
        pool,
        buffer,
        ptr,
        len,
        width,
        height,
        busy: false,
    })
}

pub fn run_linux_gui(
    theme: ThemeMode,
    config: RheaConfig,
    start_minimized: bool,
    previous_run_crashed: bool,
) -> Result<(), String> {
    let mut conn =
        Connection::<WaylandApp>::connect().map_err(|e| format!("Wayland connect failed: {e}"))?;
    conn.blocking_roundtrip()
        .map_err(|e| format!("Wayland roundtrip failed: {e}"))?;

    let compositor: WlCompositor = conn
        .bind_singleton(4..=6)
        .map_err(|e| format!("wl_compositor: {e}"))?;
    let shm: WlShm = conn
        .bind_singleton(1..=1)
        .map_err(|e| format!("wl_shm: {e}"))?;
    let wm_base: XdgWmBase = conn
        .bind_singleton(1..=6)
        .map_err(|e| format!("xdg_wm_base: {e}"))?;
    conn.set_callback_for(wm_base, |ctx| {
        if let wayrs_protocols::xdg_shell::xdg_wm_base::Event::Ping(serial) = ctx.event {
            ctx.proxy.pong(ctx.conn, serial);
        }
    });

    let surface = compositor.create_surface(&mut conn);
    let xdg_surface = wm_base.get_xdg_surface_with_cb(&mut conn, surface, xdg_surface_cb);
    let xdg_toplevel = xdg_surface.get_toplevel_with_cb(&mut conn, xdg_toplevel_cb);
    xdg_toplevel.set_app_id(&mut conn, c"rhea".to_owned());
    xdg_toplevel.set_title(&mut conn, c"Rhea Reel".to_owned());
    xdg_toplevel.set_min_size(&mut conn, MIN_WIDTH as i32, MIN_HEIGHT as i32);

    // Request Server-Side Decorations so Niri (`prefer-no-csd`) tiles/floats Rhea cleanly.
    if let Ok(deco_mgr) = conn.bind_singleton::<ZxdgDecorationManagerV1>(1..=1) {
        let deco = deco_mgr.get_toplevel_decoration(&mut conn, xdg_toplevel);
        deco.set_mode(&mut conn, zxdg_toplevel_decoration_v1::Mode::ServerSide);
    }

    let viewport = conn
        .bind_singleton::<WpViewporter>(1..=1)
        .ok()
        .map(|vp| vp.get_viewport(&mut conn, surface));

    if let Ok(frac_mgr) = conn.bind_singleton::<WpFractionalScaleManagerV1>(1..=1) {
        let _ = frac_mgr.get_fractional_scale_with_cb(&mut conn, surface, fractional_scale_cb);
    }

    let cursor_mgr = conn.bind_singleton::<WpCursorShapeManagerV1>(1..=1).ok();
    let mut cursor_shape = None;
    let mut clipboard = None;
    if let Ok(seat) = conn.bind_singleton::<WlSeat>(1..=9) {
        if let Ok(manager) = conn.bind_singleton::<WlDataDeviceManager>(1..=3) {
            clipboard = Some(Clipboard {
                manager,
                device: manager.get_data_device(&mut conn, seat),
                uri: String::new(),
            });
        }
        conn.set_callback_for(seat, seat_cb);
        let pointer = seat.get_pointer_with_cb(&mut conn, pointer_cb);
        if let Some(cm) = cursor_mgr {
            cursor_shape = Some(cm.get_pointer(&mut conn, pointer));
        }
    }

    surface.commit(&mut conn);

    let (mut wake_rx, wake_tx) = UnixStream::pair().map_err(|e| format!("wake-up socket: {e}"))?;
    let _ = wake_rx.set_nonblocking(true);
    let _ = wake_tx.set_nonblocking(true);
    let wake = Arc::new(move || {
        let _ = (&wake_tx).write_all(&[1]);
    });
    let mut shared = App::new(theme, config, probe_hardware(), DESKTOP, wake);
    shared.state.previous_run_crashed = previous_run_crashed;
    if start_minimized || shared.state.config.start_armed {
        shared.set_mode(RecorderMode::Armed);
    }

    // Bind single-instance Unix socket IPC (`$XDG_RUNTIME_DIR/rhea.sock`).
    let sock_path = ipc_socket_path();
    let _ = std::fs::remove_file(&sock_path);
    let ipc_listener = UnixListener::bind(&sock_path).ok();
    if let Some(ref listener) = ipc_listener {
        let _ = listener.set_nonblocking(true);
    }

    let mut app = WaylandApp {
        app: shared,
        logical_w: DEFAULT_WIDTH,
        logical_h: DEFAULT_HEIGHT,
        scale_120: 120,
        configured: false,
        should_quit: false,
        keymap: Keymap::default(),
        level: Level::default(),
        mods: HotkeyModifiers::NONE,
        repeat: None,
        repeat_timing: None,
        has_keyboard: false,
        input_serial: 0,
        pointer_serial: 0,
        cursor: None,
        fine_scroll: false,
        clipboard,
        shm,
        surface,
        viewport,
        cursor_shape,
        slots: [None, None],
        pixmap: None,
    };

    let _ = conn.flush(IoMode::Blocking);

    while !app.should_quit {
        if app.app.dirty && app.configured {
            app.render_and_commit(&mut conn);
        }
        let _ = conn.flush(IoMode::Blocking);

        let now = Instant::now();
        let repeat_in = app
            .repeat
            .as_ref()
            .map(|r| r.next.saturating_duration_since(now));
        let timeout = [app.app.next_wakeup(now), repeat_in]
            .into_iter()
            .flatten()
            .min()
            .map(|d| Timespec {
                tv_sec: d.as_secs() as i64,
                tv_nsec: i64::from(d.subsec_nanos()) + 1_000_000 * i64::from(d.is_zero()),
            });

        // SAFETY: `conn` stays alive and open for the entire `poll` call below.
        let wl_fd = unsafe { BorrowedFd::borrow_raw(conn.as_raw_fd()) };
        let mut fds = vec![
            PollFd::new(&wl_fd, PollFlags::IN),
            PollFd::new(&wake_rx, PollFlags::IN),
        ];
        if let Some(ref listener) = ipc_listener {
            fds.push(PollFd::new(listener, PollFlags::IN));
        }
        let _ = poll(&mut fds, timeout.as_ref());
        let ready = |i: usize| {
            fds.get(i)
                .is_some_and(|fd| !(fd.revents() & (PollFlags::IN | PollFlags::HUP)).is_empty())
        };
        let (from_compositor, woken, from_ipc) = (ready(0), ready(1), ready(2));

        if from_compositor {
            match conn.recv_events(IoMode::NonBlocking) {
                Ok(()) => {}
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
            conn.dispatch_events(&mut app);
        }
        if woken {
            let _ = wake_rx.read(&mut [0; 64]);
        }
        if from_ipc && let Some(ref listener) = ipc_listener {
            while let Ok((mut stream, _)) = listener.accept() {
                let mut cmd = String::new();
                let _ = stream.read_to_string(&mut cmd);
                let reply = handle_ipc_request(&mut app.app, cmd.trim());
                let _ = stream.write_all(reply.as_bytes());
            }
        }

        let now = Instant::now();
        if let Some(code) = app
            .repeat
            .as_ref()
            .filter(|r| r.next <= now)
            .map(|r| r.code)
        {
            app.repeat = app.repeat_timing.map(|(_, every)| KeyRepeat {
                code,
                next: now + every,
            });
            app.press_key(&mut conn, code, true);
        }
        app.app.tick(now);
        app.after_event(&mut conn);
    }

    app.app.shut_down();
    let _ = std::fs::remove_file(&sock_path);
    Ok(())
}

fn handle_ipc_request(app: &mut App, cmd: &str) -> String {
    match cmd {
        "save" => {
            app.act(UiAction::SaveReplay(None));
            let error = app.state.stats.last_status_message.clone();
            let saved = app.state.just_saved.as_ref().and_then(|p| p.file_name());
            match (error, saved) {
                (None, Some(name)) => format!("Saved {}\n", name.to_string_lossy()),
                (error, _) => format!("{}\n", error.unwrap_or_else(|| "ok".into())),
            }
        }
        "record" => {
            app.act(UiAction::ToggleRecord);
            format!("{}\n", app.state.mode.badge_label())
        }
        "toggle-replay" | "replay" | "toggle-arm" | "arm" => {
            app.act(UiAction::ToggleArm);
            format!("{}\n", app.state.mode.badge_label())
        }
        "status" => app.status_json(),
        "quit" => {
            app.act(UiAction::Quit);
            "bye\n".into()
        }
        _ => "unknown command\n".into(),
    }
}

fn xdg_surface_cb(ctx: EventCtx<WaylandApp, XdgSurface>) {
    if let xdg_surface::Event::Configure(serial) = ctx.event {
        ctx.proxy.ack_configure(ctx.conn, serial);
        ctx.state.configured = true;
        ctx.state.app.dirty = true;
    }
}

fn xdg_toplevel_cb(ctx: EventCtx<WaylandApp, XdgToplevel>) {
    match ctx.event {
        xdg_toplevel::Event::Configure(cfg) => {
            if cfg.width > 0 && cfg.height > 0 {
                ctx.state.logical_w = cfg.width as u32;
                ctx.state.logical_h = cfg.height as u32;
                ctx.state.app.dirty = true;
            }
        }
        xdg_toplevel::Event::Close => {
            ctx.state.app.act(UiAction::Quit);
            ctx.state.should_quit = true;
        }
        _ => {}
    }
}

fn fractional_scale_cb(ctx: EventCtx<WaylandApp, WpFractionalScaleV1>) {
    if let wp_fractional_scale_v1::Event::PreferredScale(scale_120) = ctx.event {
        ctx.state.scale_120 = scale_120.max(60);
        ctx.state.app.dirty = true;
    }
}

fn seat_cb(ctx: EventCtx<WaylandApp, WlSeat>) {
    if let wl_seat::Event::Capabilities(caps) = ctx.event
        && caps.contains(wl_seat::Capability::Keyboard)
        && !std::mem::replace(&mut ctx.state.has_keyboard, true)
    {
        let _ = ctx.proxy.get_keyboard_with_cb(ctx.conn, keyboard_cb);
    }
}

fn pointer_cb(ctx: EventCtx<WaylandApp, WlPointer>) {
    const BTN_LEFT: u32 = 272;
    const BTN_RIGHT: u32 = 273;
    let app = ctx.state;
    let event = match ctx.event {
        wl_pointer::Event::Enter(ev) => {
            app.pointer_serial = ev.serial;
            app.cursor = None;
            InputEvent::PointerMove(ev.surface_x.as_f32(), ev.surface_y.as_f32())
        }
        wl_pointer::Event::Motion(ev) => {
            InputEvent::PointerMove(ev.surface_x.as_f32(), ev.surface_y.as_f32())
        }
        wl_pointer::Event::Leave(_) => InputEvent::PointerLeave,
        wl_pointer::Event::Button(ev) => {
            app.input_serial = ev.serial;
            let pressed = ev.state == wl_pointer::ButtonState::Pressed;
            match (ev.button, pressed, app.app.ui.pointer()) {
                (BTN_LEFT, true, Some((x, y))) => InputEvent::PointerDown(x, y),
                (BTN_LEFT, false, _) => InputEvent::PointerUp,
                (BTN_RIGHT, true, Some((x, y))) => InputEvent::PointerReset(x, y),
                _ => return,
            }
        }
        wl_pointer::Event::AxisSource(source) => {
            app.fine_scroll = source != wl_pointer::AxisSource::Wheel;
            return;
        }
        wl_pointer::Event::Axis(ev) if ev.axis == wl_pointer::Axis::VerticalScroll => {
            let speed = if app.fine_scroll { 1.5 } else { 4.0 };
            InputEvent::Wheel(ev.value.as_f32() * speed)
        }
        _ => return,
    };
    app.input(ctx.conn, event);
}

fn is_modifier_evdev(code: u32) -> bool {
    matches!(code, 29 | 42 | 54 | 56 | 58 | 69 | 97 | 100 | 125 | 126)
}

fn keyboard_cb(ctx: EventCtx<WaylandApp, WlKeyboard>) {
    let app = ctx.state;
    match ctx.event {
        wl_keyboard::Event::Keymap(map) => {
            if map.format == wl_keyboard::KeymapFormat::XkbV1 {
                let mut text = vec![0; map.size as usize];
                if File::from(map.fd).read_exact_at(&mut text, 0).is_ok() {
                    app.keymap = Keymap::parse(&String::from_utf8_lossy(&text));
                }
            }
        }
        wl_keyboard::Event::RepeatInfo(info) => {
            app.repeat_timing = (info.rate > 0).then(|| {
                (
                    Duration::from_millis(info.delay.max(0) as u64),
                    Duration::from_secs(1) / info.rate as u32,
                )
            });
        }
        wl_keyboard::Event::Enter(_) => app.app.set_focused(true),
        wl_keyboard::Event::Leave(_) => {
            app.mods = HotkeyModifiers::NONE;
            app.repeat = None;
            app.app.set_focused(false);
            app.after_event(ctx.conn);
        }
        wl_keyboard::Event::Modifiers(m) => {
            app.mods = HotkeyModifiers {
                shift: m.mods_depressed & 0x01 != 0,
                ctrl: m.mods_depressed & 0x04 != 0,
                alt: m.mods_depressed & 0x08 != 0,
                win: m.mods_depressed & 0x40 != 0,
            };
            app.level = Level {
                shift: (m.mods_depressed | m.mods_latched) & 0x01 != 0,
                caps: m.mods_locked & 0x02 != 0,
                num_lock: m.mods_locked & 0x10 != 0,
                alt_gr: (m.mods_depressed | m.mods_latched) & 0x80 != 0,
                layout: m.group as usize,
            };
        }
        wl_keyboard::Event::Key(ev) if ev.state == wl_keyboard::KeyState::Pressed => {
            app.input_serial = ev.serial;
            if !is_modifier_evdev(ev.key) {
                app.repeat = app.repeat_timing.map(|(delay, _)| KeyRepeat {
                    code: ev.key,
                    next: Instant::now() + delay,
                });
            }
            app.press_key(ctx.conn, ev.key, false);
        }
        wl_keyboard::Event::Key(ev) if app.repeat.as_ref().is_some_and(|r| r.code == ev.key) => {
            app.repeat = None;
        }
        _ => {}
    }
}
