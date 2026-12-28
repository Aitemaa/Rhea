//! Native pure-Rust Linux Wayland / Niri window, `poll(2)` idle loop, and Unix socket IPC.

use std::ffi::c_void;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;

use rhea_core::config::default_config_path;
use rhea_core::{
    AppState, HotkeyBinding, HotkeyKey, HotkeyModifiers, HotkeySlot, RecorderMode, RheaConfig,
    ThemeMode, UiAction, diag,
};
use rhea_encode::{CaptureEngine, probe_hardware};
use rhea_ui::{DEFAULT_HEIGHT, DEFAULT_WIDTH, FrameLayout, SliderKind, render_ui};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use tiny_skia::Pixmap;
use wayrs_client::protocol::{
    WlBuffer, WlCompositor, WlKeyboard, WlPointer, WlSeat, WlShm, WlShmPool, WlSurface,
    wl_keyboard, wl_pointer, wl_seat, wl_shm,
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

use crate::debug_report;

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

struct WaylandApp {
    state: AppState,
    engine: CaptureEngine,
    layout: FrameLayout,
    logical_w: u32,
    logical_h: u32,
    scale_120: u32,
    configured: bool,
    dirty: bool,
    should_quit: bool,
    hover: Option<(f32, f32)>,
    active_slider: Option<SliderKind>,
    ctrl_held: bool,
    shift_held: bool,
    alt_held: bool,
    super_held: bool,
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

    fn save_config(&self) {
        let path = default_config_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, self.state.config.to_toml());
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
            self.dirty = true;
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

    fn handle_action(&mut self, action: UiAction) {
        match action {
            UiAction::ToggleArm => {
                let next = if self.state.mode == RecorderMode::Armed {
                    RecorderMode::Idle
                } else {
                    RecorderMode::Armed
                };
                self.engine.set_mode(next);
                self.state.mode = next;
                self.dirty = true;
            }
            UiAction::SaveReplay => {
                match self.engine.save_replay() {
                    Ok(path) => {
                        self.state.stats.last_status_message = Some(format!(
                            "Saved {}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        ));
                    }
                    Err(e) => {
                        self.state.stats.last_status_message = Some(e);
                    }
                }
                self.sync_from_engine();
                self.dirty = true;
            }
            UiAction::ToggleRecord => {
                let next = if self.state.mode == RecorderMode::Recording {
                    RecorderMode::Idle
                } else {
                    RecorderMode::Recording
                };
                self.engine.set_mode(next);
                self.state.mode = next;
                self.dirty = true;
            }
            UiAction::OpenClipsFolder => {
                let _ = std::fs::create_dir_all(&self.state.config.output_dir);
                open_path_linux(&self.state.config.output_dir);
            }
            UiAction::SaveDebugReport => {
                self.state.apply_action(UiAction::SaveDebugReport);
                self.state.stats.last_status_message = Some(
                    match debug_report::save(&self.state.config, &self.state.probe) {
                        Ok(path) => {
                            open_path_linux(&debug_report::log_dir());
                            format!(
                                "Saved {}",
                                path.file_name().unwrap_or_default().to_string_lossy()
                            )
                        }
                        Err(e) => e,
                    },
                );
                self.dirty = true;
            }
            UiAction::OpenClip(idx) => {
                if let Some(clip) = self.state.recent_clips.get(idx) {
                    open_path_linux(&clip.path);
                }
            }
            UiAction::DeleteClip(idx) => {
                if let Some(clip) = self.state.recent_clips.get(idx).cloned() {
                    let _ = std::fs::remove_file(&clip.path);
                    self.state.recent_clips =
                        rhea_encode::scan_recent_clips(&self.state.config.output_dir);
                    self.dirty = true;
                }
            }
            UiAction::SetDesktopVolumePct(pct) => {
                self.apply_slider_volume(SliderKind::DesktopVolume, pct, true);
            }
            UiAction::SetMicVolumePct(pct) => {
                self.apply_slider_volume(SliderKind::MicVolume, pct, true);
            }
            UiAction::StartHotkeyCapture(slot) => {
                self.state.apply_action(UiAction::StartHotkeyCapture(slot));
                self.dirty = true;
            }
            UiAction::CancelHotkeyCapture => {
                if self.state.recording_hotkey.is_some() || self.state.hotkey_error.is_some() {
                    self.state.apply_action(UiAction::CancelHotkeyCapture);
                    self.dirty = true;
                }
            }
            UiAction::SetHotkey(slot, binding) => {
                self.state.apply_action(UiAction::SetHotkey(slot, binding));
                self.save_config();
                self.dirty = true;
            }
            UiAction::ResetHotkeys => {
                self.state.apply_action(UiAction::ResetHotkeys);
                self.save_config();
                self.dirty = true;
            }
            UiAction::Quit => {
                self.engine.shutdown();
                self.should_quit = true;
            }
            other => {
                self.state.apply_action(other);
                diag::set_debug(self.state.config.debug_mode);
                self.engine.update_config(self.state.config.clone());
                self.save_config();
                self.dirty = true;
            }
        }
    }

    fn sync_from_engine(&mut self) {
        let (mode, stats, clips) = self.engine.snapshot_ui();
        self.state.mode = mode;
        self.state.stats.fps = stats.fps;
        self.state.stats.dropped_frames = stats.dropped_frames;
        self.state.stats.buffer_used_bytes = stats.buffer_used_bytes;
        self.state.stats.buffer_cap_bytes = stats.buffer_cap_bytes;
        self.state.stats.buffer_duration_secs = stats.buffer_duration_secs;
        self.state.stats.recording_elapsed_secs = stats.recording_elapsed_secs;
        if stats.last_status_message.is_some() {
            self.state.stats.last_status_message = stats.last_status_message;
        }
        self.state.recent_clips = clips;
    }

    fn render_and_commit(&mut self, conn: &mut Connection<Self>) {
        if !self.configured {
            return;
        }
        let scale = self.scale();
        let phys_w = ((self.logical_w as f32 * scale).round() as u32).max(1);
        let phys_h = ((self.logical_h as f32 * scale).round() as u32).max(1);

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

        self.layout = render_ui(pixmap, &self.state, scale, self.hover);

        // Pick a free double-buffer SHM slot.
        let slot_idx = if self.slots[0].as_ref().is_none_or(|s| !s.busy) {
            0
        } else {
            1
        };

        let need_slot = self.slots[slot_idx]
            .as_ref()
            .is_none_or(|s| s.width != phys_w || s.height != phys_h);
        if need_slot {
            if let Some(old) = self.slots[slot_idx].take() {
                old.buffer.destroy(conn);
                old.pool.destroy(conn);
            }
            if let Some(new_slot) = alloc_shm_slot(conn, self.shm, phys_w, phys_h, slot_idx) {
                self.slots[slot_idx] = Some(new_slot);
            } else {
                return;
            }
        }

        let Some(slot) = self.slots[slot_idx].as_mut() else {
            return;
        };

        // Convert premultiplied RGBA8 -> premultiplied BGRA8 (Wayland Argb8888 little-endian).
        let src = pixmap.data();
        // SAFETY: `slot.ptr` is mapped for `slot.len` bytes == `phys_w * phys_h * 4`.
        let dst = unsafe { std::slice::from_raw_parts_mut(slot.ptr.cast::<u8>(), slot.len) };
        for (d, s) in dst
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(src.as_chunks::<4>().0.iter())
        {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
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
        self.dirty = false;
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

fn open_path_linux(path: &Path) {
    let path = path.to_path_buf();
    // Launch and reap `xdg-open` on a detached thread with null stdio so opening a clip
    // or folder never blocks the Wayland loop or leaves zombie child processes.
    std::thread::spawn(move || {
        let _ = Command::new("xdg-open")
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    });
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
    xdg_toplevel.set_min_size(&mut conn, 660, 560);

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
    if let Ok(seat) = conn.bind_singleton::<WlSeat>(1..=9) {
        conn.set_callback_for(seat, seat_cb);
        let pointer = seat.get_pointer_with_cb(&mut conn, pointer_cb);
        if let Some(cm) = cursor_mgr {
            cursor_shape = Some(cm.get_pointer(&mut conn, pointer));
        }
    }

    surface.commit(&mut conn);

    // Probe GPUs (NVIDIA Vulkan Video / AMD RADV & VA-API / Intel Arc ANV & VA-API).
    let probe = probe_hardware();
    let mut engine = CaptureEngine::new(config.clone(), &probe);
    let mut state = AppState::new(theme, config, probe);
    state.previous_run_crashed = previous_run_crashed;
    state.recent_clips = rhea_encode::scan_recent_clips(&state.config.output_dir);
    if start_minimized || state.config.start_armed {
        engine.set_mode(RecorderMode::Armed);
        state.mode = RecorderMode::Armed;
    }

    // Bind single-instance Unix socket IPC (`$XDG_RUNTIME_DIR/rhea.sock`).
    let sock_path = ipc_socket_path();
    let _ = std::fs::remove_file(&sock_path);
    let ipc_listener = UnixListener::bind(&sock_path).ok();
    if let Some(ref listener) = ipc_listener {
        let _ = listener.set_nonblocking(true);
    }

    let mut app = WaylandApp {
        state,
        engine,
        layout: FrameLayout::default(),
        logical_w: DEFAULT_WIDTH,
        logical_h: DEFAULT_HEIGHT,
        scale_120: 120,
        configured: false,
        dirty: true,
        should_quit: false,
        hover: None,
        active_slider: None,
        ctrl_held: false,
        shift_held: false,
        alt_held: false,
        super_held: false,
        shm,
        surface,
        viewport,
        cursor_shape,
        slots: [None, None],
        pixmap: None,
    };

    let _ = conn.flush(IoMode::Blocking);

    while !app.should_quit {
        if app.dirty && app.configured {
            app.render_and_commit(&mut conn);
            let _ = conn.flush(IoMode::Blocking);
        }

        // 0% idle CPU when disarmed (infinite poll timeout); 250 ms telemetry refresh when armed/recording.
        let timeout = if app.state.mode.is_active() {
            Some(Timespec {
                tv_sec: 0,
                tv_nsec: 250_000_000,
            })
        } else {
            None
        };

        // SAFETY: `conn` stays alive and open for the entire `poll` call below.
        let wl_fd = unsafe { BorrowedFd::borrow_raw(conn.as_raw_fd()) };
        let mut fds = Vec::with_capacity(2);
        fds.push(PollFd::new(&wl_fd, PollFlags::IN));
        if let Some(ref listener) = ipc_listener {
            fds.push(PollFd::new(listener, PollFlags::IN));
        }

        let _ = poll(&mut fds, timeout.as_ref());

        if fds[0].revents().contains(PollFlags::IN) {
            match conn.recv_events(IoMode::NonBlocking) {
                Ok(()) => {}
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
            conn.dispatch_events(&mut app);
        }

        if let Some(ref listener) = ipc_listener
            && fds.len() > 1
            && fds[1].revents().contains(PollFlags::IN)
        {
            while let Ok((mut stream, _)) = listener.accept() {
                let mut cmd = String::new();
                let _ = stream.read_to_string(&mut cmd);
                let reply = handle_ipc_request(&mut app, cmd.trim());
                let _ = stream.write_all(reply.as_bytes());
            }
        }

        if app.state.mode.is_active() {
            app.sync_from_engine();
            app.dirty = true;
        }
    }

    app.engine.shutdown();
    let _ = std::fs::remove_file(&sock_path);
    Ok(())
}

fn handle_ipc_request(app: &mut WaylandApp, cmd: &str) -> String {
    match cmd {
        "save" => {
            app.handle_action(UiAction::SaveReplay);
            app.state
                .stats
                .last_status_message
                .clone()
                .unwrap_or_else(|| "ok\n".into())
        }
        "record" => {
            app.handle_action(UiAction::ToggleRecord);
            format!("{}\n", app.state.mode.badge_label())
        }
        "toggle-replay" | "replay" | "toggle-arm" | "arm" => {
            app.handle_action(UiAction::ToggleArm);
            format!("{}\n", app.state.mode.badge_label())
        }
        "status" => {
            app.sync_from_engine();
            format!(
                "{{\"mode\":\"{}\",\"fps\":{:.1},\"buffer_used_bytes\":{},\"buffer_cap_bytes\":{},\"encoder\":\"{}\"}}\n",
                app.state.mode.badge_label(),
                app.state.stats.fps,
                app.state.stats.buffer_used_bytes,
                app.state.stats.buffer_cap_bytes,
                rhea_core::gpu::json_escape(&app.state.stats.active_encoder_label)
            )
        }
        "quit" => {
            app.handle_action(UiAction::Quit);
            "bye\n".into()
        }
        _ => "unknown command\n".into(),
    }
}

fn xdg_surface_cb(ctx: EventCtx<WaylandApp, XdgSurface>) {
    if let xdg_surface::Event::Configure(serial) = ctx.event {
        ctx.proxy.ack_configure(ctx.conn, serial);
        ctx.state.configured = true;
        ctx.state.dirty = true;
    }
}

fn xdg_toplevel_cb(ctx: EventCtx<WaylandApp, XdgToplevel>) {
    match ctx.event {
        xdg_toplevel::Event::Configure(cfg) => {
            if cfg.width > 0 && cfg.height > 0 {
                ctx.state.logical_w = cfg.width as u32;
                ctx.state.logical_h = cfg.height as u32;
                ctx.state.dirty = true;
            }
        }
        xdg_toplevel::Event::Close => {
            ctx.state.handle_action(UiAction::Quit);
        }
        _ => {}
    }
}

fn fractional_scale_cb(ctx: EventCtx<WaylandApp, WpFractionalScaleV1>) {
    if let wp_fractional_scale_v1::Event::PreferredScale(scale_120) = ctx.event {
        ctx.state.scale_120 = scale_120.max(60);
        ctx.state.dirty = true;
    }
}

fn seat_cb(ctx: EventCtx<WaylandApp, WlSeat>) {
    if let wl_seat::Event::Capabilities(caps) = ctx.event
        && caps.contains(wl_seat::Capability::Keyboard)
    {
        let _ = ctx.proxy.get_keyboard_with_cb(ctx.conn, keyboard_cb);
    }
}

fn pointer_cb(ctx: EventCtx<WaylandApp, WlPointer>) {
    match ctx.event {
        wl_pointer::Event::Enter(ev) => {
            let x = ev.surface_x.as_f32();
            let y = ev.surface_y.as_f32();
            ctx.state.hover = Some((x, y));
            if let Some(cs) = ctx.state.cursor_shape {
                cs.set_shape(
                    ctx.conn,
                    ev.serial,
                    wp_cursor_shape_device_v1::Shape::Default,
                );
            }
            ctx.state.dirty = true;
        }
        wl_pointer::Event::Motion(ev) => {
            let x = ev.surface_x.as_f32();
            let y = ev.surface_y.as_f32();
            ctx.state.hover = Some((x, y));
            if let Some(kind) = ctx.state.active_slider
                && let Some(slider) = ctx.state.layout.slider(kind)
            {
                let pct = slider.value_at_x(x);
                ctx.state.apply_slider_volume(kind, pct, false);
            }
            ctx.state.dirty = true;
        }
        wl_pointer::Event::Leave(_) => {
            ctx.state.hover = None;
            if ctx.state.active_slider.take().is_some() {
                ctx.state.save_config();
            }
            ctx.state.dirty = true;
        }
        wl_pointer::Event::Button(ev) => {
            // BTN_LEFT = 272, BTN_RIGHT = 273
            if ev.button == 272 && ev.state == wl_pointer::ButtonState::Pressed {
                if let Some((hx, hy)) = ctx.state.hover {
                    if let Some(slider) = ctx.state.layout.hit_slider(hx, hy) {
                        ctx.state.active_slider = Some(slider.kind);
                        let pct = slider.value_at_x(hx);
                        ctx.state.apply_slider_volume(slider.kind, pct, false);
                    } else if let Some(action) = ctx.state.layout.hit_test(hx, hy) {
                        ctx.state.handle_action(action);
                    }
                }
            } else if ev.button == 272 && ev.state == wl_pointer::ButtonState::Released {
                if ctx.state.active_slider.take().is_some() {
                    ctx.state.save_config();
                }
            } else if ev.button == 273
                && ev.state == wl_pointer::ButtonState::Pressed
                && let Some((hx, hy)) = ctx.state.hover
                && let Some(slider) = ctx.state.layout.hit_slider(hx, hy)
            {
                ctx.state.apply_slider_volume(slider.kind, 100, true);
            }
        }
        wl_pointer::Event::Axis(ev) => {
            if ev.axis == wl_pointer::Axis::VerticalScroll
                && let Some((hx, hy)) = ctx.state.hover
                && let Some(slider) = ctx.state.layout.hit_slider(hx, hy)
            {
                let delta = ev.value.as_f32();
                if delta.abs() > 0.01 {
                    let step = if delta < 0.0 { 5 } else { -5 };
                    ctx.state.step_slider_volume(slider.kind, step);
                }
            }
        }
        _ => {}
    }
}

fn is_modifier_evdev(code: u32) -> bool {
    matches!(code, 29 | 42 | 54 | 56 | 97 | 100 | 125 | 126)
}

fn keyboard_cb(ctx: EventCtx<WaylandApp, WlKeyboard>) {
    match ctx.event {
        wl_keyboard::Event::Leave(_) => {
            ctx.state.shift_held = false;
            ctx.state.ctrl_held = false;
            ctx.state.alt_held = false;
            ctx.state.super_held = false;
            if ctx.state.state.recording_hotkey.is_some() {
                ctx.state.handle_action(UiAction::CancelHotkeyCapture);
            }
        }
        wl_keyboard::Event::Modifiers(m) => {
            ctx.state.shift_held = (m.mods_depressed & 0x01) != 0;
            ctx.state.ctrl_held = (m.mods_depressed & 0x04) != 0;
            ctx.state.alt_held = (m.mods_depressed & 0x08) != 0;
            ctx.state.super_held = (m.mods_depressed & 0x40) != 0;
        }
        wl_keyboard::Event::Key(ev) if ev.state == wl_keyboard::KeyState::Pressed => {
            let mods = HotkeyModifiers {
                ctrl: ctx.state.ctrl_held,
                alt: ctx.state.alt_held,
                shift: ctx.state.shift_held,
                win: ctx.state.super_held,
            };

            if let Some(slot) = ctx.state.state.recording_hotkey {
                if ev.key == 1 {
                    ctx.state.handle_action(UiAction::CancelHotkeyCapture);
                } else if (ev.key == 14 || ev.key == 111) && mods.is_empty() {
                    ctx.state.handle_action(UiAction::SetHotkey(slot, None));
                } else if !is_modifier_evdev(ev.key)
                    && let Some(key) = HotkeyKey::from_linux_evdev(ev.key)
                {
                    let binding = HotkeyBinding::new(mods, key);
                    if binding.is_valid_global() {
                        ctx.state
                            .handle_action(UiAction::SetHotkey(slot, Some(binding)));
                    } else {
                        ctx.state.state.hotkey_error =
                            Some("Add Ctrl, Alt, or Win for typing keys".into());
                        ctx.state.dirty = true;
                    }
                }
                return;
            }

            // Match configured custom hotkeys inside the Wayland window as well.
            if let Some(key) = HotkeyKey::from_linux_evdev(ev.key)
                && let Some(slot) = ctx.state.state.config.hotkeys.matching_slot(key, mods)
            {
                let act = match slot {
                    HotkeySlot::ToggleArm => UiAction::ToggleArm,
                    HotkeySlot::SaveReplay => UiAction::SaveReplay,
                    HotkeySlot::ToggleRecord => UiAction::ToggleRecord,
                    HotkeySlot::ToggleMic => UiAction::ToggleMicAudio,
                };
                ctx.state.handle_action(act);
                return;
            }

            // Linux evdev keycodes (Wayland key = evdev code)
            let action = match ev.key {
                1 => {
                    // Esc
                    if ctx.state.state.show_shortcuts {
                        Some(UiAction::ToggleShortcuts)
                    } else {
                        Some(UiAction::Quit)
                    }
                }
                57 => Some(UiAction::ToggleArm),            // Space
                31 => Some(UiAction::SaveReplay),           // S
                19 => Some(UiAction::ToggleRecord),         // R
                50 => Some(UiAction::ToggleMicAudio),       // M
                24 => Some(UiAction::OpenClipsFolder),      // O
                53 | 59 => Some(UiAction::ToggleShortcuts), // ? or F1
                16 if ctx.state.ctrl_held => Some(UiAction::Quit), // Ctrl+Q
                17 if ctx.state.ctrl_held => Some(UiAction::Quit), // Ctrl+W
                _ => None,
            };
            if let Some(act) = action {
                ctx.state.handle_action(act);
            }
        }
        _ => {}
    }
}
