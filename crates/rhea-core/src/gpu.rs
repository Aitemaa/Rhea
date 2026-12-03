//! Cross-GPU adapter and hardware encoder domain types (NVIDIA, AMD, Intel Arc).

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Other(u32),
}

impl GpuVendor {
    pub const PCI_NVIDIA: u32 = 0x10DE;
    pub const PCI_AMD: u32 = 0x1002;
    pub const PCI_INTEL: u32 = 0x8086;

    pub const fn from_pci_id(vendor_id: u32) -> Self {
        match vendor_id {
            Self::PCI_NVIDIA => Self::Nvidia,
            Self::PCI_AMD => Self::Amd,
            Self::PCI_INTEL => Self::Intel,
            other => Self::Other(other),
        }
    }

    pub fn from_name_hint(name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        if lower.contains("nvidia") || lower.contains("geforce") || lower.contains("nvenc") {
            Self::Nvidia
        } else if lower.contains("amd")
            || lower.contains("radeon")
            || lower.contains("amf")
            || lower.contains("vcn")
        {
            Self::Amd
        } else if lower.contains("intel")
            || lower.contains("arc")
            || lower.contains("iris")
            || lower.contains("uhd")
            || lower.contains("qsv")
            || lower.contains("quick sync")
            || lower.contains("ihd")
        {
            Self::Intel
        } else {
            Self::Other(0)
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Nvidia => "NVIDIA",
            Self::Amd => "AMD",
            Self::Intel => "INTEL",
            Self::Other(_) => "GPU",
        }
    }

    pub const fn engine_brand(self) -> &'static str {
        match self {
            Self::Nvidia => "NVENC",
            Self::Amd => "VCN / AMF",
            Self::Intel => "QuickSync / Arc",
            Self::Other(_) => "HW Enc",
        }
    }
}

impl fmt::Display for GpuVendor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.short_label())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
}

impl VideoCodec {
    pub const ALL: [Self; 3] = [Self::H264, Self::Hevc, Self::Av1];

    pub const fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Av1 => "AV1",
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Av1 => "av1",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "h264" | "avc" | "h.264" => Some(Self::H264),
            "hevc" | "h265" | "h.265" => Some(Self::Hevc),
            "av1" => Some(Self::Av1),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EncodeBackend {
    MediaFoundationMft,
    VulkanVideo,
    VaApi,
}

impl EncodeBackend {
    pub const fn label(self) -> &'static str {
        match self {
            Self::MediaFoundationMft => "Media Foundation HW MFT",
            Self::VulkanVideo => "Vulkan Video",
            Self::VaApi => "VA-API",
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::MediaFoundationMft => "mf-mft",
            Self::VulkanVideo => "vulkan-video",
            Self::VaApi => "vaapi",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayInfo {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub primary: bool,
    pub adapter_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuAdapter {
    pub id: String,
    pub name: String,
    pub vendor: GpuVendor,
    pub vendor_id: u32,
    pub device_id: u32,
    pub vram_mb: u64,
    pub driver: String,
    pub drm_render_node: Option<String>,
    pub has_display_output: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardwareEncoderInfo {
    pub name: String,
    pub vendor: GpuVendor,
    pub backend: EncodeBackend,
    pub codec: VideoCodec,
    pub adapter_id: Option<String>,
    pub zero_copy_capable: bool,
    pub low_power: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioDeviceKind {
    Output,
    Input,
}

impl AudioDeviceKind {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Output => "output",
            Self::Input => "input",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub kind: AudioDeviceKind,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedEncoder {
    pub encoder: HardwareEncoderInfo,
    pub adapter: Option<GpuAdapter>,
    pub zero_copy: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProbeReport {
    pub platform: String,
    pub displays: Vec<DisplayInfo>,
    pub adapters: Vec<GpuAdapter>,
    pub encoders: Vec<HardwareEncoderInfo>,
    pub audio_outputs: Vec<AudioDeviceInfo>,
    pub audio_inputs: Vec<AudioDeviceInfo>,
    pub notes: Vec<String>,
}

impl ProbeReport {
    /// Picks the best hardware encoder for the requested codec and optional adapter override,
    /// preferring zero-copy encoders attached to the target display's GPU across NVIDIA, AMD, and Intel Arc.
    pub fn select_encoder(
        &self,
        preferred_codec: VideoCodec,
        preferred_adapter_id: Option<&str>,
        target_display_id: Option<&str>,
    ) -> Option<SelectedEncoder> {
        let target_display = target_display_id
            .and_then(|id| self.displays.iter().find(|d| d.id == id))
            .or_else(|| self.displays.iter().find(|d| d.primary))
            .or_else(|| self.displays.first());
        let display_adapter_id = target_display.and_then(|d| d.adapter_id.as_deref());

        let mut best: Option<(i32, &HardwareEncoderInfo)> = None;

        for enc in &self.encoders {
            let mut score = 0i32;

            // Strongly prefer requested codec; fall back to H.264 before others.
            if enc.codec == preferred_codec {
                score += 1000;
            } else if enc.codec == VideoCodec::H264 {
                score += 200;
            }

            // Explicit user adapter selection.
            if let Some(pref) = preferred_adapter_id {
                if enc.adapter_id.as_deref() == Some(pref)
                    || enc
                        .name
                        .to_ascii_lowercase()
                        .contains(&pref.to_ascii_lowercase())
                {
                    score += 500;
                }
            } else if let Some(disp_adapter) = display_adapter_id
                && enc.adapter_id.as_deref() == Some(disp_adapter)
            {
                // Match display-owning GPU for zero-copy capture -> encode.
                score += 300;
            }

            if enc.zero_copy_capable {
                score += 120;
            }

            // Prefer native low-overhead GPU backends.
            match enc.backend {
                EncodeBackend::MediaFoundationMft => score += 80,
                EncodeBackend::VulkanVideo => score += 70,
                EncodeBackend::VaApi => score += 60,
            }

            if enc.low_power {
                score += 10;
            }

            if best.is_none_or(|(best_score, _)| score > best_score) {
                best = Some((score, enc));
            }
        }

        let (_, chosen) = best?;
        let adapter = chosen
            .adapter_id
            .as_deref()
            .and_then(|id| self.adapters.iter().find(|a| a.id == id))
            .or_else(|| self.adapters.iter().find(|a| a.vendor == chosen.vendor))
            .cloned();

        let same_gpu_as_display = match (display_adapter_id, chosen.adapter_id.as_deref()) {
            (Some(d), Some(e)) => d == e,
            _ => true,
        };
        let zero_copy = chosen.zero_copy_capable && same_gpu_as_display;
        let reason = if zero_copy {
            format!(
                "{} {} ({}) — zero-copy on active GPU",
                chosen.vendor.short_label(),
                chosen.codec.label(),
                chosen.backend.label()
            )
        } else {
            format!(
                "{} {} ({}) — cross-GPU transfer",
                chosen.vendor.short_label(),
                chosen.codec.label(),
                chosen.backend.label()
            )
        };

        Some(SelectedEncoder {
            encoder: chosen.clone(),
            adapter,
            zero_copy,
            reason,
        })
    }

    pub fn supported_codecs(&self) -> Vec<VideoCodec> {
        let mut out = Vec::new();
        for codec in VideoCodec::ALL {
            if self.encoders.iter().any(|e| e.codec == codec) {
                out.push(codec);
            }
        }
        out
    }

    pub fn to_json_pretty(&self) -> String {
        let mut s = String::with_capacity(1024);
        s.push_str("{\n");
        s.push_str(&format!(
            "  \"platform\": \"{}\",\n",
            json_escape(&self.platform)
        ));

        s.push_str("  \"displays\": [");
        for (i, d) in self.displays.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str("\n    {");
            s.push_str(&format!(
                "\"id\": \"{}\", \"name\": \"{}\", \"width\": {}, \"height\": {}, \"refresh_hz\": {}, \"primary\": {}",
                json_escape(&d.id),
                json_escape(&d.name),
                d.width,
                d.height,
                d.refresh_hz,
                d.primary
            ));
            if let Some(aid) = &d.adapter_id {
                s.push_str(&format!(", \"adapter_id\": \"{}\"", json_escape(aid)));
            }
            s.push('}');
        }
        if !self.displays.is_empty() {
            s.push_str("\n  ");
        }
        s.push_str("],\n");

        s.push_str("  \"adapters\": [");
        for (i, a) in self.adapters.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str("\n    {");
            s.push_str(&format!(
                "\"id\": \"{}\", \"name\": \"{}\", \"vendor\": \"{}\", \"vendor_id\": \"0x{:04x}\", \"device_id\": \"0x{:04x}\", \"vram_mb\": {}, \"driver\": \"{}\", \"has_display_output\": {}",
                json_escape(&a.id),
                json_escape(&a.name),
                a.vendor.short_label(),
                a.vendor_id,
                a.device_id,
                a.vram_mb,
                json_escape(&a.driver),
                a.has_display_output
            ));
            if let Some(node) = &a.drm_render_node {
                s.push_str(&format!(", \"drm_render_node\": \"{}\"", json_escape(node)));
            }
            s.push('}');
        }
        if !self.adapters.is_empty() {
            s.push_str("\n  ");
        }
        s.push_str("],\n");

        s.push_str("  \"encoders\": [");
        for (i, e) in self.encoders.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str("\n    {");
            s.push_str(&format!(
                "\"name\": \"{}\", \"vendor\": \"{}\", \"backend\": \"{}\", \"codec\": \"{}\", \"zero_copy_capable\": {}, \"low_power\": {}",
                json_escape(&e.name),
                e.vendor.short_label(),
                e.backend.id(),
                e.codec.id(),
                e.zero_copy_capable,
                e.low_power
            ));
            if let Some(aid) = &e.adapter_id {
                s.push_str(&format!(", \"adapter_id\": \"{}\"", json_escape(aid)));
            }
            s.push('}');
        }
        if !self.encoders.is_empty() {
            s.push_str("\n  ");
        }
        s.push_str("],\n");

        s.push_str("  \"audio_outputs\": [");
        for (i, d) in self.audio_outputs.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str("\n    {");
            s.push_str(&format!(
                "\"id\": \"{}\", \"name\": \"{}\", \"kind\": \"{}\", \"is_default\": {}",
                json_escape(&d.id),
                json_escape(&d.name),
                d.kind.id(),
                d.is_default
            ));
            s.push('}');
        }
        if !self.audio_outputs.is_empty() {
            s.push_str("\n  ");
        }
        s.push_str("],\n");

        s.push_str("  \"audio_inputs\": [");
        for (i, d) in self.audio_inputs.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str("\n    {");
            s.push_str(&format!(
                "\"id\": \"{}\", \"name\": \"{}\", \"kind\": \"{}\", \"is_default\": {}",
                json_escape(&d.id),
                json_escape(&d.name),
                d.kind.id(),
                d.is_default
            ));
            s.push('}');
        }
        if !self.audio_inputs.is_empty() {
            s.push_str("\n  ");
        }
        s.push_str("],\n");

        s.push_str("  \"notes\": [");
        for (i, n) in self.notes.iter().enumerate() {
            if i > 0 {
                s.push_str(", ");
            }
            s.push_str(&format!("\"{}\"", json_escape(n)));
        }
        s.push_str("]\n}\n");
        s
    }
}

pub fn json_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_multi_gpu_report() -> ProbeReport {
        ProbeReport {
            platform: "windows-x64".into(),
            displays: vec![DisplayInfo {
                id: "disp-0".into(),
                name: "Primary 1440p".into(),
                width: 2560,
                height: 1440,
                refresh_hz: 165,
                primary: true,
                adapter_id: Some("amd-0".into()),
            }],
            adapters: vec![
                GpuAdapter {
                    id: "amd-0".into(),
                    name: "AMD Radeon RX 7800 XT".into(),
                    vendor: GpuVendor::Amd,
                    vendor_id: GpuVendor::PCI_AMD,
                    device_id: 0x747E,
                    vram_mb: 16384,
                    driver: "AMD AMF".into(),
                    drm_render_node: None,
                    has_display_output: true,
                },
                GpuAdapter {
                    id: "intel-1".into(),
                    name: "Intel Arc A380".into(),
                    vendor: GpuVendor::Intel,
                    vendor_id: GpuVendor::PCI_INTEL,
                    device_id: 0x56A5,
                    vram_mb: 6144,
                    driver: "Intel QSV".into(),
                    drm_render_node: None,
                    has_display_output: false,
                },
                GpuAdapter {
                    id: "nv-2".into(),
                    name: "NVIDIA GeForce RTX 4070".into(),
                    vendor: GpuVendor::Nvidia,
                    vendor_id: GpuVendor::PCI_NVIDIA,
                    device_id: 0x2786,
                    vram_mb: 12288,
                    driver: "NVENC".into(),
                    drm_render_node: None,
                    has_display_output: false,
                },
            ],
            encoders: vec![
                HardwareEncoderInfo {
                    name: "AMDh264Encoder".into(),
                    vendor: GpuVendor::Amd,
                    backend: EncodeBackend::MediaFoundationMft,
                    codec: VideoCodec::H264,
                    adapter_id: Some("amd-0".into()),
                    zero_copy_capable: true,
                    low_power: false,
                },
                HardwareEncoderInfo {
                    name: "Intel Quick Sync Video AV1 Encoder".into(),
                    vendor: GpuVendor::Intel,
                    backend: EncodeBackend::MediaFoundationMft,
                    codec: VideoCodec::Av1,
                    adapter_id: Some("intel-1".into()),
                    zero_copy_capable: true,
                    low_power: true,
                },
                HardwareEncoderInfo {
                    name: "NVIDIA H.264 Encoder MFT".into(),
                    vendor: GpuVendor::Nvidia,
                    backend: EncodeBackend::MediaFoundationMft,
                    codec: VideoCodec::H264,
                    adapter_id: Some("nv-2".into()),
                    zero_copy_capable: true,
                    low_power: false,
                },
            ],
            audio_outputs: vec![],
            audio_inputs: vec![],
            notes: vec![],
        }
    }

    #[test]
    fn auto_matches_display_gpu_for_zero_copy() {
        let report = sample_multi_gpu_report();
        let sel = report
            .select_encoder(VideoCodec::H264, None, None)
            .expect("should select encoder");
        assert_eq!(sel.encoder.vendor, GpuVendor::Amd);
        assert!(sel.zero_copy);
    }

    #[test]
    fn explicit_override_picks_intel_arc_av1() {
        let report = sample_multi_gpu_report();
        let sel = report
            .select_encoder(VideoCodec::Av1, Some("intel-1"), None)
            .expect("should select Intel Arc AV1");
        assert_eq!(sel.encoder.vendor, GpuVendor::Intel);
        assert_eq!(sel.encoder.codec, VideoCodec::Av1);
        assert!(!sel.zero_copy);
    }

    #[test]
    fn explicit_override_picks_nvidia() {
        let report = sample_multi_gpu_report();
        let sel = report
            .select_encoder(VideoCodec::H264, Some("nv-2"), None)
            .expect("should select NVIDIA");
        assert_eq!(sel.encoder.vendor, GpuVendor::Nvidia);
    }
}
