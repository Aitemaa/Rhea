#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod chime;
mod debug_report;
mod theme_os;

#[cfg(target_os = "linux")]
mod desktop_linux;
#[cfg(target_os = "linux")]
mod linux_app;
#[cfg(target_os = "linux")]
mod linux_keys;

#[cfg(windows)]
mod desktop_win;

#[cfg(windows)]
mod win_app;
#[cfg(windows)]
mod win_crash;

use std::path::PathBuf;
use std::time::Instant;

use rhea_core::config::default_config_path;
use rhea_core::{AppState, ProbeReport, RheaConfig, ThemeMode, VideoCodec, diag};
use rhea_encode::probe_hardware;
use rhea_ui::{DEFAULT_HEIGHT, DEFAULT_WIDTH, Ui, demo_state, render_screenshot_png, render_ui};
use tiny_skia::Pixmap;

use crate::theme_os::detect_os_theme;

fn attach_parent_console_if_cli() {
    #[cfg(windows)]
    {
        use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        // SAFETY: harmlessly attaches stdout/stderr to invoking terminal for CLI commands.
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn load_config() -> RheaConfig {
    let path = default_config_path();
    if let Ok(text) = std::fs::read_to_string(&path) {
        RheaConfig::from_toml(&text)
    } else {
        RheaConfig::default()
    }
}

fn main() {
    let t0 = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();

    if let Some(first) = args.first().map(String::as_str) {
        match first {
            "--version" | "-V" => {
                attach_parent_console_if_cli();
                println!("rhea {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                attach_parent_console_if_cli();
                print_help();
                return;
            }
            "probe" | "--probe" => {
                attach_parent_console_if_cli();
                let report = probe_hardware();
                if args.iter().any(|a| a == "--json") {
                    print!("{}", report.to_json_pretty());
                } else {
                    print_probe_human(&report);
                }
                return;
            }
            "report" => {
                attach_parent_console_if_cli();
                match debug_report::save(&load_config(), &probe_hardware()) {
                    Ok(path) => println!("{}", path.display()),
                    Err(e) => {
                        eprintln!("error: {e}");
                        std::process::exit(1);
                    }
                }
                return;
            }
            "--bench-startup" => {
                attach_parent_console_if_cli();
                run_bench_startup(t0);
                return;
            }
            "--screenshot" => {
                attach_parent_console_if_cli();
                if let Err(e) = run_screenshot(&args[1..]) {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
                return;
            }
            "save" | "record" | "toggle-replay" | "replay" | "toggle-arm" | "arm" | "status"
            | "quit" => {
                attach_parent_console_if_cli();
                let res = send_ipc(first);
                match res {
                    Ok(reply) => {
                        print!("{reply}");
                        return;
                    }
                    Err(e) => {
                        eprintln!("error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            _ => {}
        }
    }

    let start_minimized = args.iter().any(|a| a == "--minimized");
    let theme = detect_os_theme();
    let config = load_config();
    let previous_run_crashed = debug_report::start_logging(&config);

    #[cfg(target_os = "linux")]
    let res = linux_app::run_linux_gui(theme, config, start_minimized, previous_run_crashed);

    #[cfg(windows)]
    let res = win_app::run_win_gui(theme, config, start_minimized, previous_run_crashed);

    if let Err(e) = &res {
        diag::log(format!("could not start: {e}"));
    }
    diag::finish();

    if let Err(e) = res {
        attach_parent_console_if_cli();
        eprintln!("rhea: {e}");
        std::process::exit(1);
    }
}

fn send_ipc(cmd: &str) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        linux_app::send_ipc_command(cmd)
    }
    #[cfg(windows)]
    {
        win_app::send_ipc_command(cmd)
    }
}

fn print_help() {
    println!(
        "rhea {} — Rhea Reel instant native replay & game clip recorder (NVIDIA, AMD, Intel Arc)\n\n\
         USAGE:\n  \
           rhea                                          Launch GUI\n  \
           rhea --minimized                             Launch with replay buffer active in background\n  \
           rhea probe [--json]                          Enumerate GPUs & hardware video encoders\n  \
           rhea save | record | toggle-replay | quit    Send IPC command (alias: toggle-arm)\n  \
           rhea status                                  Query live status JSON via IPC\n  \
           rhea report                                  Write a debug report (logs, crashes, settings) & print its path\n  \
           rhea --bench-startup                         Print cold-start & private RAM JSON\n  \
           rhea --screenshot <out.png> [--light] [--shortcuts]\n  \
           rhea --version                               Print version",
        env!("CARGO_PKG_VERSION")
    );
}

fn print_probe_human(report: &ProbeReport) {
    println!("Platform: {}", report.platform);
    println!("Displays ({}):", report.displays.len());
    for d in &report.displays {
        println!(
            "  - {} [{}x{} @{}Hz]{}",
            d.name,
            d.width,
            d.height,
            d.refresh_hz,
            if d.primary { " (primary)" } else { "" }
        );
    }
    println!("GPUs ({}):", report.adapters.len());
    for a in &report.adapters {
        println!(
            "  - [{}] {} (0x{:04x}:0x{:04x}, driver: {})",
            a.vendor.short_label(),
            a.name,
            a.vendor_id,
            a.device_id,
            a.driver
        );
    }
    println!("Hardware Encoders ({}):", report.encoders.len());
    for e in &report.encoders {
        println!(
            "  - [{}] {} ({}, {}, zero-copy={})",
            e.vendor.short_label(),
            e.name,
            e.codec.label(),
            e.backend.label(),
            e.zero_copy_capable
        );
    }
    if let Some(sel) = report.select_encoder(VideoCodec::H264, None, None) {
        println!("Auto-selected: {}", sel.reason);
    }
    println!("Audio Outputs ({}):", report.audio_outputs.len());
    for d in &report.audio_outputs {
        println!(
            "  - {}{}",
            d.name,
            if d.is_default { " (default)" } else { "" }
        );
    }
    println!("Microphones ({}):", report.audio_inputs.len());
    for d in &report.audio_inputs {
        println!(
            "  - {}{}",
            d.name,
            if d.is_default { " (default)" } else { "" }
        );
    }
    for note in &report.notes {
        println!("Note: {note}");
    }
}

fn run_bench_startup(t0: Instant) {
    let theme = detect_os_theme();
    let config = load_config();
    let probe = ProbeReport::default();
    let state = AppState::new(theme, config, probe);
    let mut pixmap = Pixmap::new(DEFAULT_WIDTH, DEFAULT_HEIGHT).expect("pixmap");
    render_ui(&mut pixmap, &state, &mut Ui::default(), 1.0);
    let first_frame_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let probe_start = Instant::now();
    let report = probe_hardware();
    let probe_ms = probe_start.elapsed().as_secs_f64() * 1000.0;
    let rss_kb = current_rss_kb();
    println!(
        "{{\"first_frame_ms\":{first_frame_ms:.2},\"probe_ms\":{probe_ms:.2},\"rss_kb\":{rss_kb},\"adapters\":{},\"encoders\":{}}}",
        report.adapters.len(),
        report.encoders.len()
    );
}

fn current_rss_kb() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    return rest
                        .split_whitespace()
                        .next()
                        .and_then(|n| n.parse::<u64>().ok())
                        .unwrap_or(0);
                }
            }
        }
        0
    }
    #[cfg(windows)]
    {
        use windows::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows::Win32::System::Threading::GetCurrentProcess;
        let mut pmc = PROCESS_MEMORY_COUNTERS::default();
        // SAFETY: querying current process memory counters into valid struct.
        let ok = unsafe {
            GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut pmc,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            )
        };
        if ok.is_ok() {
            (pmc.WorkingSetSize as u64) / 1024
        } else {
            0
        }
    }
}

fn run_screenshot(args: &[String]) -> Result<(), String> {
    let out_path = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .ok_or_else(|| "usage: rhea --screenshot <out.png> [--light] [--shortcuts]".to_string())?;
    let light = args.iter().any(|a| a == "--light");
    let shortcuts = args.iter().any(|a| a == "--shortcuts");

    let theme = if light {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };

    let mut ui = Ui::default();
    if shortcuts {
        ui.show_shortcuts();
    }
    render_screenshot_png(
        &demo_state(theme),
        &mut ui,
        DEFAULT_WIDTH,
        DEFAULT_HEIGHT,
        2.0,
        &out_path,
    )
}
