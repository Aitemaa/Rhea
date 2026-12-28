//! Free-form number entry, limits, suggestions and hints for the settings screen.

use crate::config::{AudioMixMode, Resolution, RheaConfig};
use crate::gpu::{DisplayInfo, VideoCodec};

pub const MIN_BITRATE_KBPS: u32 = 2_000;
pub const MAX_BITRATE_KBPS: u32 = 80_000;
pub const MIN_FPS: u32 = 15;
pub const MAX_FPS: u32 = 240;
pub const MIN_HEIGHT: u32 = 360;
pub const MIN_REPLAY_SECONDS: u32 = 5;
pub const MAX_REPLAY_SECONDS: u32 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    Bitrate,
    Resolution,
    Fps,
    ReplayLength,
    DesktopVolume,
    MicVolume,
}

/// The display being recorded, as far as limits and hints need it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Screen {
    pub width: u32,
    pub height: u32,
    pub hz: u32,
}

impl Screen {
    pub fn of(display: Option<&DisplayInfo>) -> Self {
        display.map_or(
            Self {
                width: 1920,
                height: 1080,
                hz: 60,
            },
            |d| Self {
                width: d.width.max(16),
                height: d.height.max(16),
                hz: d.refresh_hz.max(1),
            },
        )
    }

    fn max_height(self) -> u32 {
        (self.height & !1).max(16)
    }
}

/// A value ready to use, with a note when it had to be changed to fit the limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry<T> {
    pub value: T,
    pub note: Option<String>,
}

impl<T> Entry<T> {
    fn exact(value: T) -> Self {
        Self { value, note: None }
    }
}

fn normalize(text: &str) -> String {
    text.trim()
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// Splits `27.5mbps` into `27.5` and `mbps`. A comma is a decimal point unless it groups
/// thousands, as in `12,500`.
fn split_number(text: &str) -> Option<(f64, &str)> {
    let end = text
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != ',')
        .unwrap_or(text.len());
    let (digits, unit) = text.split_at(end);
    let grouped = digits
        .split_once(',')
        .is_some_and(|(_, tail)| tail.len() == 3 && !tail.contains(['.', ',']));
    let cleaned = if grouped {
        digits.replace(',', "")
    } else {
        digits.replace(',', ".")
    };
    let value: f64 = cleaned.parse().ok()?;
    value.is_finite().then_some((value, unit))
}

fn not_a_number(example: &str) -> String {
    format!("That isn't a number Rhea can use. Try {example}.")
}

/// Accepts `35`, `12,5`, `27.5 mbps`, `35000` and `35000k`.
pub fn parse_bitrate(text: &str) -> Result<Entry<u32>, String> {
    let text = normalize(text);
    let bad = || not_a_number("35");
    let (value, unit) = split_number(&text).ok_or_else(bad)?;
    let kbps = match unit {
        "" if value >= 1_000.0 => value,
        "" | "m" | "mb" | "mbps" | "mbit" | "mbit/s" | "mb/s" => value * 1_000.0,
        "k" | "kb" | "kbps" | "kbit" | "kbit/s" | "kb/s" => value,
        _ => return Err(bad()),
    };
    let rounded = (kbps / 100.0).round() * 100.0;
    if rounded < f64::from(MIN_BITRATE_KBPS) || rounded > f64::from(MAX_BITRATE_KBPS) {
        let value = rounded.clamp(f64::from(MIN_BITRATE_KBPS), f64::from(MAX_BITRATE_KBPS)) as u32;
        return Ok(Entry {
            value,
            note: Some(format!(
                "Rhea records {} to {} Mbps, so this is set to {}.",
                format_mbps(MIN_BITRATE_KBPS),
                format_mbps(MAX_BITRATE_KBPS),
                format_mbps(value)
            )),
        });
    }
    Ok(Entry::exact(rounded as u32))
}

/// Accepts `1080`, `1080p`, `1920x1080`, `4k` and `native`.
pub fn parse_resolution(text: &str, screen: Screen) -> Result<Entry<Resolution>, String> {
    let text = normalize(text);
    let bad = || not_a_number("1080");
    if matches!(text.as_str(), "native" | "display" | "auto" | "full") {
        return Ok(Entry::exact(Resolution::Native));
    }
    let height = match text.as_str() {
        "2k" => 1440.0,
        "4k" => 2160.0,
        "8k" => 4320.0,
        _ => {
            let last = text.rsplit(['x', '×', '*']).next().unwrap_or(&text);
            let (value, unit) = split_number(last).ok_or_else(bad)?;
            if !matches!(unit, "" | "p" | "px") {
                return Err(bad());
            }
            value
        }
    };
    let max = screen.max_height();
    if height > f64::from(max) {
        return Ok(Entry {
            value: Resolution::Height(max),
            note: Some(format!(
                "Your display is {}p, so that's the most Rhea can record.",
                screen.height
            )),
        });
    }
    let min = MIN_HEIGHT.min(max);
    let even = ((height / 2.0).round() * 2.0) as u32;
    if even < min {
        return Ok(Entry {
            value: Resolution::Height(min),
            note: Some(format!(
                "The smallest size is {min}p, so this is set to {min}."
            )),
        });
    }
    Ok(Entry::exact(Resolution::Height(even)))
}

/// Accepts `60`, `60fps` and `144 Hz`.
pub fn parse_fps(text: &str) -> Result<Entry<u32>, String> {
    let text = normalize(text);
    let bad = || not_a_number("60");
    let (value, unit) = split_number(&text).ok_or_else(bad)?;
    if !matches!(unit, "" | "fps" | "f" | "hz" | "/s") {
        return Err(bad());
    }
    Ok(clamped(
        value,
        MIN_FPS,
        MAX_FPS,
        &format!("Rhea records {MIN_FPS} to {MAX_FPS} fps"),
    ))
}

/// Accepts `90`, `1:30`, `2m`, `1m30s` and `1.5 min`.
pub fn parse_replay_length(text: &str) -> Result<Entry<u32>, String> {
    let text = normalize(text);
    let bad = || not_a_number("30, 1:30 or 2m");
    let seconds = parse_duration(&text).ok_or_else(bad)?;
    Ok(clamped(
        seconds,
        MIN_REPLAY_SECONDS,
        MAX_REPLAY_SECONDS,
        "Replay can be 5 seconds to 5 minutes",
    ))
}

fn parse_duration(text: &str) -> Option<f64> {
    if let Some((minutes, seconds)) = text.split_once(':') {
        let minutes: u32 = minutes.parse().ok()?;
        let seconds: u32 = seconds.parse().ok()?;
        return Some(f64::from(minutes) * 60.0 + f64::from(seconds));
    }
    let mut rest = text;
    let mut total = 0.0;
    let mut after_minutes = false;
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let (value, tail) = split_number(rest)?;
        let unit_end = tail
            .find(|c: char| !c.is_alphabetic())
            .unwrap_or(tail.len());
        let (unit, next) = tail.split_at(unit_end);
        match unit {
            "s" | "sec" | "secs" | "second" | "seconds" => total += value,
            "m" | "min" | "mins" | "minute" | "minutes" => {
                total += value * 60.0;
                after_minutes = true;
            }
            "" if next.is_empty() && (after_minutes || rest == text) => total += value,
            _ => return None,
        }
        rest = next;
    }
    Some(total)
}

/// Accepts `85` and `85%`.
pub fn parse_volume(text: &str) -> Result<Entry<u8>, String> {
    let text = normalize(text);
    let bad = || not_a_number("100");
    let (value, unit) = split_number(&text).ok_or_else(bad)?;
    if !matches!(unit, "" | "%") {
        return Err(bad());
    }
    let max = u32::from(RheaConfig::MAX_AUDIO_VOLUME_PCT);
    let entry = clamped(value, 0, max, &format!("Volume goes from 0 to {max}%"));
    Ok(Entry {
        value: entry.value as u8,
        note: entry.note,
    })
}

fn clamped(value: f64, min: u32, max: u32, limits: &str) -> Entry<u32> {
    let rounded = value.round();
    if rounded < f64::from(min) || rounded > f64::from(max) {
        let value = rounded.clamp(f64::from(min), f64::from(max)) as u32;
        return Entry {
            value,
            note: Some(format!("{limits}, so this is set to {value}.")),
        };
    }
    Entry::exact(rounded as u32)
}

pub fn format_mbps(kbps: u32) -> String {
    if kbps.is_multiple_of(1_000) {
        format!("{}", kbps / 1_000)
    } else {
        format!("{:.1}", f64::from(kbps) / 1_000.0)
    }
}

/// `30 s`, `2 min` or `1 min 30 s`.
pub fn format_length(seconds: u32) -> String {
    match (seconds / 60, seconds % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

/// A bitrate that keeps fast motion clean at this size, frame rate and codec.
pub fn suggested_bitrate_kbps(width: u32, height: u32, fps: u32, codec: VideoCodec) -> u32 {
    let pixels = f64::from(width) * f64::from(height) * f64::from(fps);
    let reference = 1920.0 * 1080.0 * 60.0;
    let efficiency = match codec {
        VideoCodec::H264 => 1.0,
        VideoCodec::Hevc => 0.75,
        VideoCodec::Av1 => 0.6,
    };
    let mbps = (20.0 * (pixels / reference).powf(0.75) * efficiency).round();
    (mbps.clamp(4.0, 80.0) as u32) * 1_000
}

pub fn bitrate_hint(kbps: u32, height: u32, fps: u32, codec: VideoCodec, suggested: u32) -> String {
    let what = format!("{height}p at {fps} fps in {}", codec.label());
    let ratio = f64::from(kbps) / f64::from(suggested.max(1));
    if ratio < 0.5 {
        format!("Low for {what}. Fast motion will look blocky.")
    } else if ratio < 0.8 {
        format!("On the low side for {what}. Fast motion may lose detail.")
    } else if ratio <= 1.3 {
        format!("A good match for {what}.")
    } else if ratio <= 2.6 {
        "Above the suggestion. Sharper fast motion, bigger files.".into()
    } else {
        "Far above the suggestion. Mostly bigger files.".into()
    }
}

pub fn resolution_hint(resolution: Resolution, screen: Screen) -> String {
    let (w, h) = resolution.resolve(screen.width, screen.height);
    if h >= screen.max_height() {
        format!("Records {w} × {h}. Same as your display.")
    } else {
        format!(
            "Records {w} × {h}, scaled down from {} × {}.",
            screen.width, screen.height
        )
    }
}

pub fn fps_hint(fps: u32, hz: u32) -> String {
    if fps > hz {
        format!("Your display shows {hz} frames a second, so the extra frames are repeats.")
    } else if fps == hz {
        format!("Every frame your {hz} Hz display shows.")
    } else if hz.is_multiple_of(fps) {
        format!("Divides evenly into your {hz} Hz display, so motion stays smooth.")
    } else {
        format!("Doesn't divide evenly into {hz} Hz, so motion can look slightly uneven.")
    }
}

pub const fn codec_hint(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::H264 => "Plays everywhere. Needs more bitrate for the same quality.",
        VideoCodec::Hevc => {
            "Sharper than H.264 at the same size. Some browsers and apps can't play it."
        }
        VideoCodec::Av1 => "Smallest files for the quality. Older phones and TVs can't play it.",
    }
}

pub const fn tracks_hint(mode: AudioMixMode) -> &'static str {
    match mode {
        AudioMixMode::SingleMixed => "Game and mic together. Plays correctly everywhere.",
        AudioMixMode::DualTrack => {
            "Game and mic on their own tracks, for editing. Some players only play the first."
        }
    }
}

/// Frame-rate quick picks for a display: 30, 60, then full refresh rate and an even half of it.
pub fn fps_choices(hz: u32) -> Vec<u32> {
    let mut out = vec![30, 60];
    let half = if hz.is_multiple_of(2) { hz / 2 } else { hz };
    for fps in [half, hz] {
        if (MIN_FPS..=MAX_FPS).contains(&fps) && !out.contains(&fps) {
            out.push(fps);
        }
    }
    out.sort_unstable();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const QHD: Screen = Screen {
        width: 2560,
        height: 1440,
        hz: 144,
    };

    fn bitrate(text: &str) -> u32 {
        parse_bitrate(text).unwrap().value
    }

    #[test]
    fn bitrate_accepts_the_ways_people_write_it() {
        assert_eq!(bitrate("35"), 35_000);
        assert_eq!(bitrate(" 27.5 Mbps "), 27_500);
        assert_eq!(bitrate("12,5"), 12_500);
        assert_eq!(bitrate("12,500"), 12_500);
        assert_eq!(bitrate("35000"), 35_000);
        assert_eq!(bitrate("35000k"), 35_000);
        assert_eq!(bitrate("8000 kbps"), 8_000);
        assert_eq!(bitrate("33.33"), 33_300);
    }

    #[test]
    fn bitrate_out_of_range_is_clamped_with_a_reason() {
        let high = parse_bitrate("500").unwrap();
        assert_eq!(high.value, MAX_BITRATE_KBPS);
        assert_eq!(
            high.note.as_deref(),
            Some("Rhea records 2 to 80 Mbps, so this is set to 80.")
        );
        assert_eq!(parse_bitrate("0").unwrap().value, MIN_BITRATE_KBPS);
        assert!(parse_bitrate("80").unwrap().note.is_none());
    }

    #[test]
    fn junk_is_rejected_not_guessed() {
        for junk in ["", "abc", "12 bananas", "1.2.3", "-5", "."] {
            assert!(parse_bitrate(junk).is_err(), "{junk:?}");
            assert!(parse_fps(junk).is_err(), "{junk:?}");
            assert!(parse_replay_length(junk).is_err(), "{junk:?}");
            assert!(parse_resolution(junk, QHD).is_err(), "{junk:?}");
            assert!(parse_volume(junk).is_err(), "{junk:?}");
        }
    }

    #[test]
    fn resolution_accepts_height_size_and_names() {
        let parse = |t: &str| parse_resolution(t, QHD).unwrap().value;
        assert_eq!(parse("1080"), Resolution::Height(1080));
        assert_eq!(parse("1080p"), Resolution::Height(1080));
        assert_eq!(parse("1920x1080"), Resolution::Height(1080));
        assert_eq!(parse("1920 × 1080"), Resolution::Height(1080));
        assert_eq!(parse("901"), Resolution::Height(902));
        assert_eq!(parse("Native"), Resolution::Native);
        let too_big = parse_resolution("4k", QHD).unwrap();
        assert_eq!(too_big.value, Resolution::Height(1440));
        assert!(too_big.note.unwrap().contains("1440p"));
        assert_eq!(parse("100"), Resolution::Height(MIN_HEIGHT));
    }

    #[test]
    fn replay_length_accepts_clock_and_unit_forms() {
        let parse = |t: &str| parse_replay_length(t).unwrap().value;
        assert_eq!(parse("90"), 90);
        assert_eq!(parse("1:30"), 90);
        assert_eq!(parse("2m"), 120);
        assert_eq!(parse("1m30s"), 90);
        assert_eq!(parse("1m30"), 90);
        assert_eq!(parse("1 min 30 sec"), 90);
        assert_eq!(parse("1.5 min"), 90);
        assert_eq!(parse("45s"), 45);
        assert_eq!(parse("1"), MIN_REPLAY_SECONDS);
        assert_eq!(parse("10m"), MAX_REPLAY_SECONDS);
        assert!(parse_replay_length("1h").is_err());
    }

    #[test]
    fn fps_and_volume_clamp() {
        assert_eq!(parse_fps("144 Hz").unwrap().value, 144);
        assert_eq!(parse_fps("1000").unwrap().value, MAX_FPS);
        assert_eq!(parse_fps("1").unwrap().value, MIN_FPS);
        assert_eq!(parse_volume("85%").unwrap().value, 85);
        assert_eq!(parse_volume("900").unwrap().value, 200);
    }

    #[test]
    fn suggestion_follows_size_rate_and_codec() {
        let s = |w, h, f, c| suggested_bitrate_kbps(w, h, f, c);
        assert_eq!(s(1920, 1080, 60, VideoCodec::H264), 20_000);
        assert_eq!(s(1920, 1080, 60, VideoCodec::Hevc), 15_000);
        assert!(s(2560, 1440, 60, VideoCodec::H264) > 20_000);
        assert!(s(640, 360, 15, VideoCodec::Av1) >= 4_000);
        assert!(s(7680, 4320, 240, VideoCodec::H264) <= MAX_BITRATE_KBPS);
    }

    #[test]
    fn hints_match_the_numbers() {
        assert!(bitrate_hint(5_000, 1440, 60, VideoCodec::Hevc, 23_000).starts_with("Low for"));
        assert!(bitrate_hint(23_000, 1440, 60, VideoCodec::Hevc, 23_000).starts_with("A good"));
        assert!(bitrate_hint(80_000, 1440, 60, VideoCodec::Hevc, 23_000).starts_with("Far above"));
        assert!(fps_hint(72, 144).starts_with("Divides evenly"));
        assert!(fps_hint(60, 144).starts_with("Doesn't divide"));
        assert!(fps_hint(240, 144).contains("repeats"));
        assert_eq!(
            resolution_hint(Resolution::Native, QHD),
            "Records 2560 × 1440. Same as your display."
        );
        assert_eq!(fps_choices(144), vec![30, 60, 72, 144]);
        assert_eq!(fps_choices(60), vec![30, 60]);
        assert_eq!(fps_choices(360), vec![30, 60, 180]);
    }

    #[test]
    fn lengths_read_naturally() {
        assert_eq!(format_length(30), "30 s");
        assert_eq!(format_length(120), "2 min");
        assert_eq!(format_length(90), "1 min 30 s");
        assert_eq!(format_mbps(27_500), "27.5");
        assert_eq!(format_mbps(35_000), "35");
    }
}
