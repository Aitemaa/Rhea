# Rhea Reel: Product Requirements Document

| | |
|---|---|
| **Product** | Rhea Reel (`rhea`, formerly Karec), instant native replay & game clip recorder (NVIDIA, AMD, Intel Arc) |
| **Family** | K·A·R·E·L·I suite: **K**lio Pad (notes), **A**rgus Snap (screenshots), **R**hea Reel (replay & clip recorder), **E**nki Darkroom (photo editor), **L**yra Audio (voice & soundboard), **I**ris Loupe (image viewer) |
| **Owner** | Ignatius Karel |
| **Status** | Draft v0.1 |
| **Date** | 2026-11-24 |
| **Language** | 100% Rust |

---

## 1. Summary

Rhea Reel replaces bloated game clippers and replay recorders — **Medal.tv**, **NVIDIA App / ShadowPlay**, **AMD Adrenalin ReLive**, **Xbox Game Bar**, and overkill **OBS Replay Buffer** setups — with a single, instant, anti-cheat-safe native binary that works across **all modern GPUs (NVIDIA, AMD, and Intel Arc)** on Windows 10/11 and Linux (Wayland / Niri). It continuously captures display and audio directly through zero-copy OS compositor and GPU hardware-encode pipelines into a strictly bounded compressed ring buffer in RAM, flushing the last 15–120 seconds to a standard `.mp4` in under 100 ms on a hotkey press.

Named after **Rhea**, the Greek Titaness of time's flow (the **R** in **K·A·R·E·L·I** — Karel Ignatius), paired with *Reel* for continuous ring-buffered replay capture and the broadcast `REC` tally dot rendered in the suite `#E8262D` brand red.

---

## 2. Problem & Competitive Baseline

Existing desktop clippers force an ugly trade-off between vendor lock-in, Electron bloat, or broadcast-studio complexity:

- **Medal.tv** *(est.)*: ~400–600 MB installed, 500 MB–1.5 GB RAM across Electron renderers and background updaters, 3–8 s cold start, mandatory accounts, ads/telemetry, and aggressive overlay injection.
- **NVIDIA App / ShadowPlay** *(est.)*: ~400+ MB installed, 200–450 MB RAM across multiple resident services, strictly locked to NVIDIA GPUs, and increasingly bundled with telemetry/login prompts.
- **AMD Adrenalin ReLive** *(est.)*: Coupled to the full Radeon driver suite, AMD-only, and unavailable in minimal driver installs.
- **Intel Arc Control / Graphics Software** *(est.)*: Intel-only, heavy web-backed UI, inconsistent replay reliability.
- **OBS Studio (Replay Buffer)** *(est.)*: ~300 MB installed, 250–600 MB base RAM (+ buffer), 1.5–4 s cold start; engineered for live broadcasting with scenes, plugins, and Qt/CEF overhead that a pure clipper does not need.
- **Xbox Game Bar** *(est.)*: Windows-only, sluggish WinUI overlay, weak codec/bitrate/multi-track audio control.

> All incumbent numbers above are community-reported estimates. Measuring local baselines (cold start, private RAM, CPU %, and FPS impact in a repeatable 3D workload) on reference Windows and Linux hardware is an explicit **M0** deliverable before M1 sign-off.

---

## 3. Goals and Non-Goals

### Goals
1. **Universal GPU hardware encoding (NVIDIA, AMD, Intel Arc):** Zero vendor lock-in. Automatically discover and run on NVENC, AMD VCE/VCN (AMF), and Intel Quick Sync Video / Arc hardware encoders via OS-native APIs with zero bundled FFmpeg binaries.
2. **Zero-copy GPU pipeline & minimal FPS impact:** Keep capture, `BGRA → NV12` color conversion/scaling, and video encoding entirely on GPU memory/silicon (≤ 1.5% CPU while replay buffer is armed at 1080p60).
3. **100% anti-cheat safe by design:** Never inject DLLs, never hook DirectX/Vulkan in game processes, never call `OpenProcess` on games, never install low-level keyboard hooks (`WH_KEYBOARD_LL`), and never render topmost overlay windows over fullscreen games. Safe for Vanguard, EAC, BattlEye, FACEIT, and Ricochet.
4. **Tiny footprint & bounded memory:** Single portable pure-Rust binary (no Electron, WebView2, Qt, .NET, or bundled FFmpeg). Compressed GOP ring buffer drops oldest GOPs automatically so RAM stays strictly capped over 8+ hour sessions.
5. **Instant clip flush:** Saving a 30–60 s replay writes already-encoded packets straight to a `faststart` `.mp4` in ≤ 100 ms with zero re-encoding and zero in-game hitching.
6. **Native OS feel & K·A·R·E·L·I suite cohesion:** Windows 10/11 (Win32 + dark/light + Per-Monitor DPI v2 + tray) and Linux Wayland / Niri (`prefer-no-csd`, fractional scale, zero XWayland), styled with the exact K·A·R·E·L·I suite neutral palette + single `#E8262D` REC accent.
7. **Zero residue & zero telemetry:** 0% CPU when disarmed, zero lingering processes after `Quit`, offline-only, no accounts, no auto-updaters.

### Non-Goals (v1)
- **Live streaming (RTMP / SRT / Twitch / TikTok Live):** Use OBS for live production; Rhea Reel is strictly a local replay & clip recorder.
- **Scene compositing, webcam overlays, or browser sources:** No multi-layer scene graph or Chromium/CEF embedding.
- **DLL-injection Game Capture:** Explicitly excluded to guarantee anti-cheat safety across every competitive title.
- **In-game HUD overlays:** Use a subtle native audio chime and optional OS toast notification instead of drawing over games.
- **Cloud hosting, auto-uploading, accounts, or social feed:** Clips stay local in the user's folder.
- **Full non-linear video editor:** Simple lossless trim and Discord target-MB compression are scoped for v0.2+, not a full timeline editor.
- **Software CPU fallback encoding (`x264`/`x265`) in v1:** Hardware GPU encoding is required for low-overhead gameplay clipping; if no hardware encoder is available, Rhea surfaces a clear diagnostic card rather than silently pegging the CPU.

---

## 4. Performance & Footprint Budgets

| Metric | Incumbents (est.) | Target (bare-metal) | CI Hard Cap |
| :--- | :--- | :--- | :--- |
| **Release binary** | 300–600 MB installed | ≤ 3.5 MiB | ≤ 6.0 MiB |
| **Private RAM (idle UI, disarmed)** | 200–1,500 MB | ≤ 25 MB (Win) / ≤ 20 MB (Linux) | — |
| **Active replay overhead (excl. ring buffer)** | +150–400 MB | ≤ 45 MB | — |
| **Ring buffer RAM (configurable)** | Variable / leaky | Exact bitrate × duration cap (e.g., 30 s @ 12 Mbps ≈ 45 MB) | Hard byte cap |
| **Cold start → first usable frame** | 1.5–8.0 s | ≤ 150 ms | — |
| **Hotkey → `.mp4` written (30 s clip)** | 0.5–3.0 s | ≤ 100 ms | — |
| **UI interaction latency** | 30–100 ms | ≤ 16 ms (1 frame) | — |
| **CPU load while armed (1080p60 HW enc)** | 3–12% | ≤ 1.5% | — |
| **Idle CPU (disarmed) / after Quit** | 1–4% / 2–6 services | 0.0% / 0 processes | 0% |

---

## 5. Multi-GPU Compatibility Matrix (NVIDIA, AMD, Intel Arc)

Rhea Reel is engineered around vendor-neutral OS/graphics interfaces rather than vendor-specific SDKs, so one binary runs natively across all three GPU ecosystems and hybrid multi-GPU systems (e.g., laptop iGPU + dGPU, or desktop dGPU + Intel Arc secondary encoder):

| Layer | Windows 10 / 11 (x64) | Linux Wayland / CachyOS + Niri (x64) |
| :--- | :--- | :--- |
| **Display Capture** | `Windows.Graphics.Capture` (WGC, primary) + `IDXGIOutputDuplication` (fallback) → `ID3D11Texture2D` | `ext-image-copy-capture-v1` (primary on Niri) / `zwlr_screencopy_manager_v1` (fallback) → `DMA-BUF` |
| **Color Convert & Scale (`BGRA → NV12`)** | `ID3D11VideoContext::VideoProcessorBlt` (fixed-function GPU video processor) | Vulkan Compute shader (`BGRA → NV12`) on the encode GPU |
| **Hardware Encode — NVIDIA** | Media Foundation Hardware MFT (`NVENC` H.264 / HEVC / AV1 via `IMFDXGIDeviceManager`) | **Vulkan Video** (`VK_KHR_video_encode_h264` / `h265`, driver 550+ / open kernel module) |
| **Hardware Encode — AMD** | Media Foundation Hardware MFT (`AMF/VCN` H.264 / HEVC / AV1 via `IMFDXGIDeviceManager`) | **Vulkan Video** (Mesa RADV) + **VA-API** (`libva.so.2` runtime `dlopen`) fallback |
| **Hardware Encode — Intel Arc & iGPU** | Media Foundation Hardware MFT (`QuickSync` H.264 / HEVC / AV1 via `IMFDXGIDeviceManager`) | **Vulkan Video** (Mesa ANV) + **VA-API** (`libva.so.2` runtime `dlopen`) fallback |
| **Adapter Enumeration & Selection** | `IDXGIFactory6` lists all adapters + vendor/device IDs; defaults to the adapter owning the target monitor, with manual override | `vkEnumeratePhysicalDevices` + DRM render nodes (`/dev/dri/renderD*`); defaults to display GPU, with manual override |
| **Codec Selection** | **H.264 (AVC)** default (universal playback); **HEVC (H.265)** and **AV1** auto-enabled when the selected GPU reports HW MFT support | **H.264 (AVC)** default; **HEVC (H.265)** when GPU exposes `VK_KHR_video_encode_h265` / VA-API HEVC |
| **Audio Capture** | WASAPI Loopback (system/game audio) + optional separate WASAPI Mic capture | PipeWire native capture (desktop monitor sink + optional mic source) |
| **Audio Encode** | Built-in Media Foundation **AAC-LC MFT** (`48 kHz`, stereo, `160–192 kbps`) | Pure-Rust AAC-LC encoder (or runtime `dlopen` `libopus.so.0` for Opus-in-MP4; finalized in M0 spike) |
| **Container Muxer** | `rhea-mux` — 100% pure-Rust `faststart` ISO BMFF (`.mp4`) muxer | `rhea-mux` — identical pure-Rust `.mp4` muxer |

### Multi-GPU & Edge-Case Rules
1. **Automatic adapter matching:** On laptops (Intel/AMD iGPU + NVIDIA/AMD dGPU) or dual-GPU desktops, Rhea queries which adapter owns the chosen display so capture and encode stay on the same GPU by default (zero PCIe copy).
2. **Explicit adapter override:** Users with a dedicated encode GPU (e.g., gaming on an NVIDIA/AMD card while offloading encode to an Intel Arc card or Intel iGPU) can pick any detected hardware encoder in Settings; Rhea clearly labels whether the path is *Zero-Copy (same GPU)* or *Cross-GPU Copy*.
3. **Graceful device reset / Alt-Tab / resolution change:** On `DXGI_ERROR_DEVICE_REMOVED`, display mode switch, or monitor hotplug, Rhea tears down and rebuilds the capture + encoder pipeline automatically within 250 ms without crashing or leaking handles.
4. **HDR tonemapping safety:** If the captured display is in HDR (`R16G16B16A16_FLOAT` / `R10G10B10A2_UNORM`), v0.1 converts to SDR `NV12` via D3D11 VideoProcessor color-space metadata (no blown-out washed clips); true 10-bit HDR HEVC/AV1 recording is deferred to v0.2.

---

## 6. Functional Requirements

### Core Workflows (v0.1 MVP)
1. **Instant Replay Buffer:**
   - Configurable replay window: any length from `5 s` to `5 min`, `30 s` by default.
   - Free output settings: any height from 360p to native (**1080p** by default, aspect ratio preserved), `15–240` fps (`60` by default) and `2–80 Mbps` (`12` by default), each with suggested values; CBR or VBR rate control; 2-second GOP interval (`IDR` every 2 s) so saved clips start cleanly within 0–2 s of the requested duration.
   - Strictly bounded RAM ring buffer storing compressed elementary video + audio packets with monotonic microsecond PTS/DTS timestamps; evicts oldest whole GOP when capacity is reached.
   - Pressing **Save Replay** (`Alt+F10` default) snapshots the ring buffer from the earliest valid IDR keyframe covering the window, muxes to `Rhea_YYYY-MM-DD_HH-MM-SS.mp4` (`faststart` `moov`-first layout) on a background I/O thread, plays a subtle confirmation chime (optional), and fires a native OS notification.
2. **Manual Recording:**
   - Toggle start/stop (`Alt+F9` default) to stream encoded packets directly to disk as a crash-safe fragmented `.mp4` (fMP4), independent of replay duration limits.
3. **Dual Audio Tracks (Game + Mic):**
   - Capture default system output (WASAPI Loopback / PipeWire monitor) and optional microphone input.
   - Per-source volume slider + mute toggle in the compact UI; option to mix into **1 track** (default, instant Discord/player compatibility) or record **2 separate audio tracks** inside `.mp4` for post-editing.
4. **Hardware Probe & Diagnostics Panel:**
   - Displays detected GPUs (vendor badge: NVIDIA / AMD / Intel), active encoder name (e.g., `NVIDIA NVENC H.264`, `AMD VCN H.264`, `Intel Arc QSV H.264`), zero-copy status, live ring-buffer RAM usage (`42.4 / 45.0 MB`), actual capture FPS, and dropped-frame counter.
5. **Compact Control Window & Recent Clips Shelf:**
   - Single compact window (default `716 × 612` logical px) with two tabs:
     - **Clips:** how much replay is ready, a bar to drag to save less of it, Save and Record buttons, desktop and mic mute buttons with level meters, and the saved clips with previews, duration, size and time. Each clip has **Play**, **Copy**, **Rename**, **Show in folder** and **Delete** with undo (Recycle Bin or trash).
     - **Settings:** Video, Audio, Replay, Shortcuts and General pages. Every number can be typed. Changes that would clear the replay ask first.
   - Closing the window minimizes to system tray while armed (or exits cleanly when disarmed / via `Quit`), guaranteeing **0 processes** after explicit Quit.
6. **System Tray & Anti-Cheat-Safe Hotkeys:**
   - **Windows:** `RegisterHotKey` for global Save Replay (`Alt+F10`), Toggle Manual Record (`Alt+F9`), Toggle Arm (`Alt+F8`), and Mic Mute (`Alt+M`). Zero `WH_KEYBOARD_LL` hooks.
   - **Linux (Wayland / Niri):** Single-instance Unix domain socket IPC (`rhea save`, `rhea record`, `rhea arm`, `rhea quit`) designed to be bound directly in `~/.config/niri/config.kdl` (zero X11/evdev keylogging required).

### Keyboard Shortcuts & CLI / IPC

| Shortcut (In-App) | Global Default (Win) / IPC (Linux) | Action |
| :--- | :--- | :--- |
| `Space` | `Alt+F8` / `rhea toggle-arm` | Arm / Disarm replay buffer |
| `S` | `Alt+F10` / `rhea save` | Save replay buffer to `.mp4` |
| `R` | `Alt+F9` / `rhea record` | Start / stop manual recording |
| `M` | `Alt+M` / `rhea toggle-mic` | Mute / unmute microphone |
| `O` | — | Open clips output folder |
| `?` / `F1` | — | Shortcuts page |
| `Esc` / `Ctrl+W` | — | Hide to tray (if armed) or close |
| `Ctrl+Q` | `rhea quit` | Stop capture & exit cleanly (0 processes) |

**CLI Interface:**
```bash
rhea                                     # launch UI (or focus existing instance via IPC)
rhea --minimized                         # launch directly armed in tray / daemon mode
rhea save                                # IPC: flush replay buffer to .mp4
rhea record                              # IPC: toggle manual recording
rhea toggle-arm                          # IPC: arm / disarm replay buffer
rhea status --json                       # IPC: print armed state, GPU encoder, buffer MB, FPS
rhea probe --json                        # enumerate all detected GPUs & HW encoders (NVIDIA/AMD/Intel)
rhea quit                                # IPC: gracefully stop & exit
rhea --version                           # print version
rhea --bench-startup                     # JSON cold-start + private RAM timings
rhea --screenshot out.png [--light]      # deterministic offscreen PNG render of UI
```

### Deferred to v0.2+
- **Lossless quick-trim popup** (drag in/out markers on the saved clip, stream-copy trim in < 100 ms with `rhea-mux`).
- **1-click Discord target-size shrink** (hardware re-encode clip to fit under 10 MB / 25 MB).
- **Per-application audio capture** (Windows 10 20348+ `AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS` to exclude Discord/music from game clips).
- **True 10-bit HDR HEVC / AV1 recording** with BT.2020 / PQ metadata boxes in `rhea-mux`.
- **Auto-arm on fullscreen game launch** (polling foreground window class / title list without `OpenProcess` or injection).
- **XDG Desktop Portal ScreenCast** backend for GNOME / KDE Wayland compositors outside Niri/wlroots.

---

## 7. Architecture (100% Pure Rust)

### Workspace Layout
- `crates/rhea-core` — **Zero external dependencies.** Config schema (TOML/INI-style minimal parser or tiny pure-Rust serde), state machine (`Idle` / `Armed` / `Recording` / `Flushing`), GOP ring-buffer data structure (`GopRingBuffer` with strict byte budget and IDR-aligned snapshot extraction), A/V timestamp normalizer/drift guard, hotkey/CLI command parser, and exact K·A·R·E·L·I suite `Palette::DARK` / `Palette::LIGHT` tokens. 100% unit-testable on Linux and Windows without GPU hardware.
- `crates/rhea-mux` — **Zero external dependencies.** Pure-Rust ISO BMFF (`.mp4`) muxer supporting H.264 (`avcC`), HEVC (`hvcC`), AV1 (`av1C`), AAC-LC (`esds`), and Opus (`dOps`), supporting both `faststart` standard MP4 (for replay flushes) and fragmented MP4 (for crash-safe manual recording). Validated in CI by round-trip structure checks and `ffprobe` validation where available.
- `crates/rhea-encode` — Hardware encoder abstraction (`VideoEncoder` trait, `AdapterInfo`, `Vendor { Nvidia, Amd, Intel, Other }`, `Codec { H264, Hevc, Av1 }`, `EncoderCapabilities`):
  - Windows backend: raw `windows` crate bindings to D3D11, DXGI, WGC, D3D11 VideoProcessor, and Media Foundation Hardware MFTs + WASAPI.
  - Linux backend: pure-Rust `wayrs-client` + `wayrs-protocols` (`ext-image-copy-capture-v1`, `zwp_linux_dmabuf_v1`) + runtime `dlopen` Vulkan Video (`ash`) / VA-API (`libva.so.2`) + audio capture.
- `crates/rhea-ui` — Pure-Rust 2D software/native UI layout & renderer (`tiny-skia` or Direct2D on Win / `wl_shm` on Linux), shared deterministic offscreen renderer for `--screenshot`, embedded subset **Archivo** font (`OFL.txt`), and Lucide 24-grid stroked icons.
- `crates/rhea-app` — Thin binary entrypoint (`#![cfg_attr(windows, windows_subsystem = "windows")]`), single-instance IPC (Named Pipe on Windows, Unix domain socket on Linux), tray integration, CLI flags (`--probe`, `--bench-startup`, `--screenshot`), and OS window loop.

### Pure-Rust & Zero-C-Toolchain Policy
- **Rust toolchain:** Edition `2024`, `rust-version = "1.88"`, `resolver = "3"`.
- **Forbidden crates (enforced in CI via `cargo tree`):** `cc`, `cmake`, `pkg-config`, `wayland-sys`, `webview2`, `wry`, `tauri`, `winit`, `wgpu`, `ffmpeg-next`, `gstreamer`.
- **Linux shared-library rule:** Zero link-time dependencies on `libwayland`, `libX11`, `libgtk`, `libQt`, `libavcodec`, or `libffmpeg`. Hardware video encode libraries on Linux (`libvulkan.so.1`, optional `libva.so.2`) are loaded **lazily at runtime via `dlopen`** only when probing/arming capture, so the binary builds with zero C toolchains and starts even on headless CI runners.
- **Safety & reliability:** Every `unsafe` block carries a `// SAFETY:` invariant comment; zero `unwrap()` / `expect()` on capture, encoder, COM, or file I/O paths; encoder or device failures degrade to an in-window diagnostic card rather than crashing.
- **Startup critical path:** Paint the first window frame immediately from cached config + last-known adapter summary; run live GPU/MFT/Vulkan hardware probe asynchronously on a worker thread right after first present so cold start stays ≤ 150 ms.

---

## 8. Design & UX Specification

- **Exact K·A·R·E·L·I Suite Palette:** Copies `Palette::DARK` (`#141414` bg, `#1B1B1B` panel, `#222222` surface, `#2B2B2B` line, `#F2F1EE` text, `#8F8E89` muted, `#E8262D` brand red) and `Palette::LIGHT` (`#EFEEE9` bg, `#F8F7F4` panel, `#E4E3DE` surface, `#D8D6CF` line, `#191919` text, `#696863` muted, `#E8262D` brand red) verbatim into `crates/rhea-core/src/theme.rs`.
- **OS Theme Following:**
  - Windows: `HKCU\...\Personalize\AppsUseLightTheme` + `DwmSetWindowAttribute` (`DWMWA_USE_IMMERSIVE_DARK_MODE`, `DWMWA_CAPTION_COLOR`, `DWMWA_BORDER_COLOR`, `DWMWA_TEXT_COLOR`) + live `WM_SETTINGCHANGE` handling.
  - Linux: `RHEA_THEME` env override → `$XDG_CONFIG_HOME/gtk-3.0/settings.ini` → `GTK_THEME` → dark default.
- **Restrained Single Red Accent (`#E8262D`):** Reserved strictly for the active `REC` / `ARMED` status tally dot, the tray icon armed badge, and destructive hover on clip delete. 95%+ of the UI remains warm neutral with 1 px hairline dividers (`line`) and standard radii (`10 / 15 / 16 / 20` logical px).
- **Typography & Icons:** Embedded Latin-subset **Archivo** (`Regular`, `Medium`, `SemiExpanded-SemiBold`) + system monospace for bitrates/timings/keycaps, and Lucide-style `24×24` stroked icons (`stroke-width: 1.75`).
- **Brand Assets:**
  - `assets/icon.svg` (`1024×1024`): `#222222` rounded tile (`32..992`, `rx="216"`), bold geometric split white `R`, subtle `#4A4A4A` circular replay loop arc motif behind the `R`, and `#E8262D` concentric broadcast `REC` tally mark centered inside the `R` bowl at `(500, 396)`.
  - `assets/icon.ico`: Multi-size (`16–256 px`) Windows icon generated from `assets/icon.svg`.
  - `assets/banner.svg` (`1280×320`): `#141414` rounded card (`rx="24"`), `165×165` icon tile + geometric stroked uppercase `RHEA` wordmark with the shared `grain` SVG filter, matching `#E8262D` REC mark inside the wordmark `R`, and tracked editorial `REEL` subtitle.

---

## 9. Packaging, Installers & Distribution

- **Windows:**
  - Inno Setup 6 per-user installer (`rhea-<ver>-windows-x64-setup.exe`, no UAC prompt, installs to `%LOCALAPPDATA%\Programs\Rhea Reel`, optional "Start Rhea armed in background when I sign in" task, graceful `rhea quit` hook before upgrade/uninstall, preserves user config & clips on uninstall).
  - Standalone portable `rhea.exe` + `.zip` + `SHA256SUMS.txt`.
- **Linux (CachyOS / Arch / Niri):**
  - `packaging/linux/install.sh` (`~/.local/bin/rhea`, `rhea.desktop`, scalable `rhea.svg`).
  - `packaging/linux/rhea.desktop` (`StartupWMClass=rhea`).
  - `packaging/niri/rhea.kdl` (floating window rule matching `app-id=r#"^rhea$"#` + copy-pasteable Niri binds for `rhea save` and `rhea record`).
  - `packaging/arch/PKGBUILD` for native Arch / CachyOS packaging.
- **Storage & Portable Paths:**
  - Config: `%APPDATA%\rhea\config.toml` (Windows) / `$XDG_CONFIG_HOME/rhea/config.toml` (Linux).
  - Default clips folder: `%USERPROFILE%\Videos\Rhea` (Windows) / `$XDG_VIDEOS_DIR/Rhea` or `~/Videos/Rhea` (Linux).
  - Portable mode: if a `rhea.toml` sits beside the executable, config is read/written locally.

---

## 10. Phased Milestones & Verification Plan

### M0 — Scaffold, Probe Spike & Competitive Baseline
- Create private repo `Aitemaa/Rhea` and local checkout `/home/karel/code/personal/Rhea`.
- Commit `docs/PRD.md`, workspace skeleton (`rhea-core`, `rhea-mux`, `rhea-encode`, `rhea-ui`, `rhea-app`), brand SVGs/ICO, and `.github/workflows/ci.yml` with pure-Rust `cargo tree` gate, `ldd` check, and 6 MiB release size cap.
- Implement `rhea probe --json` on both Windows (DXGI + Media Foundation Hardware MFT enumeration) and Linux (Vulkan Video + VA-API device probe) and verify detection across NVIDIA, AMD, and Intel Arc hardware/drivers.
- Finalize M0 audio-encode decision for Linux (pure-Rust AAC-LC vs runtime `dlopen` `libopus.so.0` in MP4) and record local incumbent baseline numbers.

### M1 — v0.1 MVP (End-to-End Replay & Manual Recording)
- Implement `GopRingBuffer` + A/V sync + unit tests in `rhea-core` (memory bound, IDR alignment, PTS wrap/drift tests).
- Implement `rhea-mux` pure-Rust `faststart` MP4 & fMP4 muxer with automated bitstream/box validation tests.
- Implement Windows zero-copy pipeline (`WGC`/`DXGI` → `D3D11 VideoProcessor` → `Media Foundation HW MFT` + `WASAPI Loopback/Mic` + `AAC MFT` + `RegisterHotKey` + Tray).
- Implement Linux Wayland/Niri pipeline (`ext-image-copy-capture-v1` → `Vulkan Compute + Vulkan Video` / `VA-API` + `PipeWire` audio + Unix socket IPC).
- Build native K·A·R·E·L·I control window (dark + light theme, live GPU/buffer readout, saved clips, settings with free input).
- Implement `--bench-startup` and `--screenshot` offscreen renders (`docs/screenshots/rhea-dark.png`, `docs/screenshots/rhea-light.png`) and verify visually.

### M2 — Packaging, Multi-GPU Matrix Verification & Release Pipeline
- Run real hardware verification across NVIDIA, AMD, and Intel Arc systems (recording actual binary size, RAM, CPU %, cold start, and save latency).
- Test anti-cheat compatibility with competitive titles (Valorant / EAC / BattlEye) verifying zero blocks or warnings.
- Ship Windows Inno Setup `.iss`, portable zip, Linux `install.sh` + `.desktop` + `rhea.kdl` + `PKGBUILD`, `.github/workflows/release.yml` (draft GitHub Release + `SHA256SUMS.txt`), and final `README.md` with real screenshots and measured footprint table.
