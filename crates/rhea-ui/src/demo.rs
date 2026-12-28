//! A made-up recorder state for the documentation screenshots and for tests.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rhea_core::{
    AppState, AudioDeviceInfo, AudioDeviceKind, ClipLibrary, DisplayInfo, EncodeBackend,
    GpuAdapter, GpuVendor, HardwareEncoderInfo, ProbeReport, RecentClip, RecorderMode, Resolution,
    RheaConfig, ThemeMode, Thumbnail, VideoCodec,
};

/// Tuesday 24 November 2026, 21:14 local time.
const NOW: i64 = 1_795_554_840;

/// Replay running with four saved clips.
pub fn demo_state(theme: ThemeMode) -> AppState {
    let dir = PathBuf::from(r"D:\Videos\Rhea");
    let config = RheaConfig {
        output_dir: dir.clone(),
        mic_enabled: true,
        codec: VideoCodec::Hevc,
        resolution: Resolution::Native,
        bitrate_kbps: 35_000,
        ..RheaConfig::default()
    };
    let mut state = AppState::new(theme, config, demo_probe());
    state.mode = RecorderMode::Armed;
    state.replay_on = true;
    state.now_local_secs = NOW;
    state.stats.buffer_duration_secs = 26.4;
    state.stats.desktop_level = 0.35;
    state.stats.mic_level = 0.12;

    const MB: u64 = 1024 * 1024;
    let clips = vec![
        clip(&dir, "Ace on Ascent", 9 * 60, 30.0, 129 * MB, 0),
        clip(&dir, "Rhea_2026-11-24_20-48-19", 26 * 60, 30.0, 126 * MB, 1),
        clip(&dir, "Clutch 1v3", 25 * 3600, 12.0, 52 * MB, 2),
        clip(
            &dir,
            "Rhea_Rec_2026-11-22_18-20-05",
            51 * 3600,
            372.0,
            1_540 * MB,
            3,
        ),
    ];
    state.library = Arc::new(ClipLibrary {
        total_count: clips.len(),
        total_bytes: clips.iter().map(|c| c.size_bytes).sum(),
        clips,
    });
    state
}

fn clip(dir: &Path, stem: &str, age_secs: i64, secs: f32, bytes: u64, scene: u32) -> RecentClip {
    let file_name = format!("{stem}.mp4");
    RecentClip {
        path: dir.join(&file_name),
        file_name,
        size_bytes: bytes,
        duration_secs: Some(secs),
        modified_local_secs: NOW - age_secs,
        thumbnail: Some(Arc::new(scenery(scene))),
    }
}

/// Layered hills under a fading sky, in place of real game footage.
fn scenery(scene: u32) -> Thumbnail {
    const SCENES: [[[u8; 3]; 3]; 4] = [
        [[214, 138, 96], [92, 74, 110], [28, 26, 44]],
        [[120, 168, 196], [58, 98, 104], [18, 38, 42]],
        [[92, 96, 148], [48, 46, 92], [14, 14, 30]],
        [[206, 190, 150], [128, 116, 84], [46, 44, 34]],
    ];
    let [sky, far, near] = SCENES[scene as usize % SCENES.len()];
    let phase = scene as f32 * 1.7;
    let mut rgb = Vec::with_capacity(Thumbnail::BYTES);
    for y in 0..Thumbnail::HEIGHT {
        for x in 0..Thumbnail::WIDTH {
            let (fx, fy) = (x as f32, y as f32 / Thumbnail::HEIGHT as f32);
            let ridge = 0.52 + 0.09 * (fx * 0.045 + phase).sin() + 0.04 * (fx * 0.11).sin();
            let front = 0.76 + 0.07 * (fx * 0.03 + phase * 2.0).cos();
            let (color, shade) = if fy > front {
                (near, 1.0)
            } else if fy > ridge {
                (far, 1.12 - (fy - ridge) * 0.9)
            } else {
                (sky, 0.62 + fy * 0.75)
            };
            rgb.extend(color.map(|c| (f32::from(c) * shade).clamp(0.0, 255.0) as u8));
        }
    }
    Thumbnail { rgb }
}

fn demo_probe() -> ProbeReport {
    let display = |id: &str, name: &str, (width, height), refresh_hz, primary| DisplayInfo {
        id: id.into(),
        name: name.into(),
        width,
        height,
        refresh_hz,
        primary,
        adapter_id: Some("gpu-0".into()),
    };
    let gpu = |id: &str, name: &str, vendor, vendor_id, main| GpuAdapter {
        id: id.into(),
        name: name.into(),
        vendor,
        vendor_id,
        device_id: 0x2786,
        vram_mb: 12_288,
        driver: String::new(),
        drm_render_node: None,
        has_display_output: main,
    };
    let encoder = |name: &str, vendor, gpu: &str, codec| HardwareEncoderInfo {
        name: name.into(),
        vendor,
        backend: EncodeBackend::MediaFoundationMft,
        codec,
        adapter_id: Some(gpu.into()),
        zero_copy_capable: true,
        low_power: false,
    };
    let audio = |id: &str, name: &str, kind, is_default| AudioDeviceInfo {
        id: id.into(),
        name: name.into(),
        kind,
        is_default,
    };
    let mut encoders: Vec<_> = VideoCodec::ALL
        .into_iter()
        .map(|codec| encoder("NVIDIA NVENC", GpuVendor::Nvidia, "gpu-0", codec))
        .collect();
    encoders.extend(
        [VideoCodec::H264, VideoCodec::Hevc]
            .map(|codec| encoder("Intel Quick Sync", GpuVendor::Intel, "gpu-1", codec)),
    );
    ProbeReport {
        platform: "windows-x64".into(),
        displays: vec![
            display("DISPLAY1", "Display 1", (2560, 1440), 144, true),
            display("DISPLAY2", "Display 2", (1920, 1080), 60, false),
        ],
        adapters: vec![
            gpu(
                "gpu-0",
                "NVIDIA GeForce RTX 4070",
                GpuVendor::Nvidia,
                GpuVendor::PCI_NVIDIA,
                true,
            ),
            gpu(
                "gpu-1",
                "Intel UHD Graphics 770",
                GpuVendor::Intel,
                GpuVendor::PCI_INTEL,
                false,
            ),
        ],
        encoders,
        audio_outputs: vec![
            audio(
                "out-0",
                "Headphones (HyperX Cloud III)",
                AudioDeviceKind::Output,
                true,
            ),
            audio(
                "out-1",
                "Speakers (Realtek USB Audio)",
                AudioDeviceKind::Output,
                false,
            ),
        ],
        audio_inputs: vec![
            audio(
                "in-0",
                "Microphone (Elgato Wave:3)",
                AudioDeviceKind::Input,
                true,
            ),
            audio(
                "in-1",
                "Headset Mic (HyperX Cloud III)",
                AudioDeviceKind::Input,
                false,
            ),
        ],
        notes: Vec::new(),
    }
}
