<p align="center">
  <img src="assets/banner.svg" alt="Rhea Reel: Instant native pure-Rust replay &amp; game clip recorder" width="100%">
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20%7C%20Linux%20Wayland-262626?style=flat-square&labelColor=0a0a0a" alt="Platform: Windows 10/11 | Linux Wayland">
  <img src="https://img.shields.io/badge/built%20with-Rust%20%C2%B7%20DXGI%20%C2%B7%20Wayland-262626?style=flat-square&labelColor=0a0a0a" alt="Built with Rust · DXGI · Wayland">
  <img src="https://img.shields.io/badge/GPUs-NVIDIA%20%C2%B7%20AMD%20%C2%B7%20Intel%20Arc-262626?style=flat-square&labelColor=0a0a0a" alt="GPUs: NVIDIA · AMD · Intel Arc">
  <img src="https://img.shields.io/badge/status-early%20stage-e8262d?style=flat-square&labelColor=0a0a0a" alt="Status: early stage">
  <img src="https://img.shields.io/badge/size-1.33%20MiB%20Win%20%C2%B7%201.29%20MiB%20Linux-262626?style=flat-square&labelColor=0a0a0a" alt="Binary size">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-262626?style=flat-square&labelColor=0a0a0a" alt="License: MIT"></a>
</p>

<p align="center">
  <a href="#screenshots">Screenshots</a> ·
  <a href="#footprint">Footprint</a> ·
  <a href="#shortcuts">Shortcuts</a> ·
  <a href="#cli">CLI</a> ·
  <a href="#installing--building">Installing &amp; Building</a> ·
  <a href="docs/PRD.md">PRD</a> ·
  <a href="#license">License</a>
</p>

---

**Rhea Reel** (`rhea`, formerly *Karec*) is an instant native replay &amp; game clip recorder for **Windows 10/11** and **Linux (Wayland)** — 100% pure Rust, one portable binary, works across **NVIDIA, AMD, and Intel Arc** GPUs, zero anti-cheat hooks, zero bloat.

Named after **Rhea**, the Greek Titaness of time's flow — continuously rolling time in a bounded ring buffer and capturing any moment on demand. **Rhea Reel** is the **R** in the **K · A · R · E · L · I** pure-Rust desktop suite by Karel Ignatius: [Klio Pad](https://github.com/Aitemaa/Klio) (`klio`, notepad), [Argus Snap](https://github.com/Aitemaa/Argus) (`argus`, screenshots &amp; OCR), **Rhea Reel** (`rhea`, replay &amp; clip recorder), [Enki Darkroom](https://github.com/Aitemaa/Enki) (`enki`, non-destructive photo editor), [Lyra Audio](https://github.com/Aitemaa/Lyra) (`lyra`, soundboard &amp; voice changer), and [Iris Loupe](https://github.com/Aitemaa/Iris) (`iris`, image viewer) — sharing the same warm neutral tokens, hairline chrome, and single `#E8262D` accent, with light/dark following your OS theme.

- **All modern GPUs, zero vendor lock-in:** automatically probes and prefers zero-copy hardware encode on the active display GPU across **NVIDIA NVENC**, **AMD VCN / AMF**, and **Intel Arc / Iris Xe QuickSync** (H.264, HEVC, AV1) — no NVIDIA App, no Adrenalin overlay, no FFmpeg bundled.
- **100% anti-cheat safe by construction:** compositor-level capture (`IDXGIOutputDuplication` on Windows, `zwlr_screencopy_manager_v1` / PipeWire on Wayland) and standard `RegisterHotKey` / compositor IPC. Zero DLL injection, zero `OpenProcess` on games, zero `WH_KEYBOARD_LL` hooks, zero topmost game overlays.
- **Instant replay ring buffer &amp; pure-Rust MP4 muxer:** keeps the last 15–120 s of compressed video &amp; audio packets in a strictly capped GOP-aligned RAM ring and flushes `faststart` `.mp4` (`moov` before `mdat`) atomically on hotkey; manual recording streams crash-safe fragmented MP4 (`fMP4`).
- **Native Windows WASAPI audio &amp; device selectors:** captures desktop loopback audio and any Windows microphone via shared-mode WASAPI, resamples/mixes in pure Rust, and encodes 48 kHz stereo AAC-LC via Media Foundation into either **1 Track (Mix)** or **2 Tracks (MP4)** — with clickable **Desktop Output** and **Microphone** selectors right in the HUD.
- **Native Windows &amp; Linux Wayland stacks:** raw `windows` Win32 + DXGI + D3D11 + WASAPI + Media Foundation on Windows; pure-Rust `wayrs-client` over `$WAYLAND_DISPLAY` (`xdg-decoration` server-side mode, fractional scale, `poll(2)` 0% idle loop, zero GUI/codec `.so` links) tested live on CachyOS + Niri.

Full requirements: [docs/PRD.md](docs/PRD.md).

## Screenshots

<p align="center">
  <img src="docs/screenshots/rhea-dark.png" alt="Rhea Reel dark theme studio deck on CachyOS + Niri with live ring-buffer monitor and capture inspector" width="84%">
</p>

<p align="center">
  <img src="docs/screenshots/rhea-light.png" alt="Rhea Reel light theme studio deck with GOP ring timeline, audio channel strips, and recent clips" width="84%">
</p>

<sub>Rendered offscreen by Rhea's own renderer (<code>rhea --screenshot docs/screenshots/rhea-dark.png</code> and <code>--light</code>).</sub>

## Footprint

Measured live on **CachyOS + Niri** (`WAYLAND_DISPLAY=wayland-1`, Intel Iris Xe) and GitHub Actions (`windows-latest`):

| Metric | NVIDIA App / Medal / OBS (est.) | **Rhea Win** | **Rhea Linux (Niri)** | PRD target |
| :--- | :--- | :--- | :--- | :--- |
| **Release binary** | 300–900 MB installed | **1.33 MiB** (1,393,664 B) | **1.29 MiB** (1,348,672 B) | ≤ 3.5 MiB |
| **Private RAM (idle)** | 150–600 MB | **14.9 MB** (`15,248 KB` RSS) | **12.4 MB** (`12,676 KB` RSS) | ≤ 35 MB |
| **Cold start → first frame** | 1,000–4,000 ms | **7.14 ms** (probe: 27.95 ms) | **5.14 ms** (probe: 19.84 ms) | ≤ 120 ms |
| **Dynamic `.so` GUI/codec deps** | FFmpeg / Qt / CEF / Electron | Win32 / DXGI / MF only | **0** (`libc`, `libm`, `libgcc_s` only) | 0 |
| **Idle CPU / after close** | 1–5% / persistent daemons | **0% / 0 processes** | **0% / 0 processes** | 0% / 0 |

## Shortcuts

| Window Key | Global / Niri Bind | Action |
| :--- | :--- | :--- |
| `Space` | `Alt+F8` / `rhea toggle-replay` | Start or stop instant replay buffer |
| `S` | `Alt+F10` / `rhea save` | Save replay buffer to `faststart` `.mp4` |
| `R` | `Alt+F9` / `rhea record` | Start or stop manual recording |
| `M` | `Alt+M` | Toggle microphone mute |
| `O` | — | Open saved clips folder |
| `?` / `F1` | — | Toggle keyboard shortcuts overlay |
| `Esc` | — | Close overlay or close window |
| `Ctrl+Q` | `rhea quit` | Stop capture and exit cleanly (0 processes) |

## CLI

```bash
rhea                                           # launch control window
rhea --minimized                               # start replay buffer in background (tray / IPC)
rhea probe [--json]                            # list displays, GPUs (NVIDIA/AMD/Intel), HW encoders
rhea save                                      # IPC: flush replay buffer to .mp4
rhea record                                    # IPC: toggle manual recording
rhea toggle-replay                             # IPC: start/stop replay buffer (alias: toggle-arm)
rhea status                                    # IPC: print live recorder status
rhea quit                                      # IPC: clean shutdown
rhea report                                    # write a debug report (logs, crashes, settings) and print its path
rhea --version                                 # print version
rhea --bench-startup                           # JSON startup + probe + RSS timings
rhea --screenshot out.png [--light]            # offscreen 2x HiDPI PNG render
```

## Troubleshooting

Stutter, crash, or anything odd:

1. Click the `?` button at the top right (or press `F1`) and turn on **Debug mode**.
2. Play until the problem happens. Save a replay of it if you can.
3. Click `?` again and click **Save report**. The `logs` folder opens with a `report-….txt` file.

If Rhea crashed, start it again and save the report then. `rhea report` does the same from a terminal, even when the app will not start.

The report starts with a diagnosis: `!encoder_behind`, `!capture_late`, `!screen_still`, `!audio_gap`, `!capture_interrupted`, `!capture_stuck` and so on, each with a short explanation. Below that are your settings, hardware, crash records and the latest logs. It is a plain text file that stays on your PC until you share it. Your home folder path is hidden, but audio device names and clip file names are included.

Rhea always keeps a small log, with one line every 10 seconds while recording. Debug mode writes one every second and adds slow frames and system load. Logs live in `%APPDATA%\rhea\logs` on Windows and `~/.config/rhea/logs` on Linux, and old ones are removed automatically.

On Linux, override auto-detected GTK theme with `RHEA_THEME=dark` or `RHEA_THEME=light`.

## Installing & Building

Requires Rust 1.88+ (edition 2024).

### Windows

Download `rhea-<version>-windows-x64-setup.exe` from Releases (per-user install into `%LOCALAPPDATA%\Programs\Rhea Reel` with no admin prompt, optional "Start armed on login" task, clean uninstaller that preserves clips and settings), or grab the standalone portable `rhea.exe`.

To build from source:

```powershell
cargo build --release -p rhea-app    # → target\release\rhea.exe
cargo test --workspace
```

### Linux (Wayland / CachyOS + Niri)

```bash
cargo build --release -p rhea-app    # → target/release/rhea
cargo test --workspace

# Install ~/.local/bin/rhea, desktop entry, and icon:
./packaging/linux/install.sh
```

Or build an Arch / CachyOS package via `cd packaging/arch && makepkg -si`.

Optional Niri snippet (see [`packaging/niri/rhea.kdl`](packaging/niri/rhea.kdl)):

```kdl
window-rule {
    match app-id=r#"^rhea$"#
    open-floating true
    default-column-width { fixed 716; }
    default-window-height { fixed 548; }
}

binds {
    Alt+F10 { spawn "rhea" "save"; }
    Alt+F9  { spawn "rhea" "record"; }
    Alt+F8  { spawn "rhea" "toggle-replay"; }
}
```

## License

MIT — Ignatius Karel. See [LICENSE](LICENSE).
The bundled **Archivo** UI typeface is licensed under the [SIL Open Font License 1.1](assets/fonts/OFL.txt).
