//! Finds saved clips and reads or writes the length and preview stored inside them.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rhea_core::{ClipLibrary, RecentClip, Thumbnail};

use crate::local_time::local_secs;

const MAX_LISTED: usize = 60;
const INFO_UUID: &[u8; 16] = b"rheaclip-preview";
const INFO_VERSION: u8 = 1;
const HEADER_LEN: usize = 32;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipInfo {
    pub duration_secs: Option<f32>,
    pub thumbnail: Option<Arc<Thumbnail>>,
}

/// A trailing `uuid` box, which players skip, holding the clip's length and preview.
pub fn info_box(duration_ms: u32, thumbnail: Option<&Thumbnail>) -> Vec<u8> {
    let rgb = thumbnail
        .map(|t| t.rgb.as_slice())
        .filter(|rgb| rgb.len() == Thumbnail::BYTES)
        .unwrap_or_default();
    let len = HEADER_LEN + rgb.len();
    let mut out = Vec::with_capacity(len);
    out.extend((len as u32).to_be_bytes());
    out.extend(b"uuid");
    out.extend(INFO_UUID);
    out.extend([INFO_VERSION, 0, 0, 0]);
    out.extend(duration_ms.to_be_bytes());
    out.extend(rgb);
    out
}

pub fn append_info(path: &Path, duration_ms: u32, thumbnail: Option<&Thumbnail>) -> io::Result<()> {
    let mut file = OpenOptions::new().append(true).open(path)?;
    file.write_all(&info_box(duration_ms, thumbnail))
}

fn parse_info_box(bytes: &[u8]) -> Option<ClipInfo> {
    let header = bytes.get(..HEADER_LEN)?;
    let len = u32::from_be_bytes(header[..4].try_into().ok()?) as usize;
    if len != bytes.len()
        || &header[4..8] != b"uuid"
        || &header[8..24] != INFO_UUID
        || header[24] != INFO_VERSION
    {
        return None;
    }
    let ms = u32::from_be_bytes(header[28..32].try_into().ok()?);
    let rgb = &bytes[HEADER_LEN..];
    Some(ClipInfo {
        duration_secs: Some(ms as f32 / 1000.0),
        thumbnail: (rgb.len() == Thumbnail::BYTES)
            .then(|| Arc::new(Thumbnail { rgb: rgb.to_vec() })),
    })
}

pub fn read_info(path: &Path) -> ClipInfo {
    let Ok(mut file) = File::open(path) else {
        return ClipInfo::default();
    };
    for len in [HEADER_LEN + Thumbnail::BYTES, HEADER_LEN] {
        let mut tail = vec![0; len];
        if file.seek(SeekFrom::End(-(len as i64))).is_ok()
            && file.read_exact(&mut tail).is_ok()
            && let Some(info) = parse_info_box(&tail)
        {
            return info;
        }
    }
    ClipInfo {
        duration_secs: movie_header_duration(&mut file),
        thumbnail: None,
    }
}

/// Reads the length from the `moov/mvhd` box; fragmented files leave it empty.
fn movie_header_duration(file: &mut File) -> Option<f32> {
    const MAX_BOXES: usize = 16;
    let mut offset = 0u64;
    for _ in 0..MAX_BOXES {
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut head = [0u8; 16];
        file.read_exact(&mut head).ok()?;
        let short = u64::from(u32::from_be_bytes(head[..4].try_into().ok()?));
        let len = if short == 1 {
            u64::from_be_bytes(head[8..16].try_into().ok()?)
        } else {
            short
        };
        if &head[4..8] == b"moov" {
            let mut body = [0u8; 44];
            file.seek(SeekFrom::Start(offset + 8)).ok()?;
            file.read_exact(&mut body).ok()?;
            if &body[4..8] != b"mvhd" {
                return None;
            }
            let word = |at: usize| u32::from_be_bytes([0, 1, 2, 3].map(|i| body[at + i]));
            let (timescale, duration) = if body[8] == 1 {
                (word(28), (u64::from(word(32)) << 32) | u64::from(word(36)))
            } else {
                (word(20), u64::from(word(24)))
            };
            return (timescale > 0 && duration > 0)
                .then(|| (duration as f64 / f64::from(timescale)) as f32);
        }
        if len < 8 {
            return None;
        }
        offset = offset.checked_add(len)?;
    }
    None
}

/// Lists the newest clips in `dir`, reusing what `known` already read from unchanged files.
pub fn scan_library(dir: &Path, known: &[RecentClip]) -> ClipLibrary {
    let Ok(entries) = fs::read_dir(dir) else {
        return ClipLibrary::default();
    };
    let mut library = ClipLibrary::default();
    let mut found: Vec<(SystemTime, RecentClip)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_mp4 = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("mp4"));
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !is_mp4 || !meta.is_file() {
            continue;
        }
        library.total_count += 1;
        library.total_bytes += meta.len();
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        found.push((
            modified,
            RecentClip {
                file_name: entry.file_name().to_string_lossy().into_owned(),
                path,
                size_bytes: meta.len(),
                modified_local_secs: local_secs(modified),
                ..RecentClip::default()
            },
        ));
    }
    found.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    found.truncate(MAX_LISTED);
    library.clips = found
        .into_iter()
        .map(|(_, mut clip)| {
            let unchanged = known.iter().find(|k| {
                k.path == clip.path
                    && k.size_bytes == clip.size_bytes
                    && k.modified_local_secs == clip.modified_local_secs
            });
            if let Some(k) = unchanged {
                clip.duration_secs = k.duration_secs;
                clip.thumbnail = k.thumbnail.clone();
            } else {
                let info = read_info(&clip.path);
                clip.duration_secs = info.duration_secs;
                clip.thumbnail = info.thumbnail;
            }
            clip
        })
        .collect();
    library
}

#[cfg(test)]
mod tests {
    use super::*;
    use rhea_core::{EncodedPacket, RingSnapshot, TrackKind, VideoCodec};
    use rhea_mux::{VideoColor, VideoTrackConfig, mux_faststart_mp4};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rhea-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn three_second_clip() -> Vec<u8> {
        let bgra = vec![90u8; 64 * 64 * 4];
        let video = (0..3u64)
            .map(|i| EncodedPacket {
                track: TrackKind::Video,
                pts_us: i * 1_000_000,
                dts_us: i * 1_000_000,
                duration_us: 1_000_000,
                is_keyframe: true,
                data: crate::h264_ipcm::encode_bgra_idr_annex_b(&bgra, 64, 64, 64, 64, i as u32)
                    .into(),
            })
            .collect();
        let snapshot = RingSnapshot {
            video,
            audio_desktop: Vec::new(),
            audio_mic: Vec::new(),
            duration_us: 3_000_000,
        };
        let cfg = VideoTrackConfig {
            codec: VideoCodec::H264,
            width: 64,
            height: 64,
            fps: 1,
            color: VideoColor::Unspecified,
        };
        mux_faststart_mp4(&snapshot, &cfg, None).unwrap()
    }

    #[test]
    fn length_and_preview_survive_a_rename() {
        let dir = temp_dir("info");
        let thumb = Thumbnail {
            rgb: (0..Thumbnail::BYTES).map(|i| i as u8).collect(),
        };
        let path = dir.join("Rhea_2026-12-28_10-00-00.mp4");
        fs::write(&path, three_second_clip()).unwrap();
        append_info(&path, 29_500, Some(&thumb)).unwrap();
        let renamed = dir.join("Ace.mp4");
        fs::rename(&path, &renamed).unwrap();
        let info = read_info(&renamed);
        assert_eq!(info.duration_secs, Some(29.5));
        assert_eq!(info.thumbnail.as_deref(), Some(&thumb));

        append_info(&renamed, 1_000, None).unwrap();
        let info = read_info(&renamed);
        assert_eq!(info.duration_secs, Some(1.0));
        assert!(info.thumbnail.is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn clips_from_older_versions_still_report_their_real_length() {
        let dir = temp_dir("old");
        let path = dir.join("old.mp4");
        fs::write(&path, three_second_clip()).unwrap();
        let secs = read_info(&path).duration_secs.unwrap();
        assert!((secs - 3.0).abs() < 0.05, "{secs}");
        fs::write(&path, b"not a video").unwrap();
        assert_eq!(read_info(&path), ClipInfo::default());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn scan_counts_everything_and_reuses_known_clips() {
        let dir = temp_dir("scan");
        for name in ["a.mp4", "b.MP4", "notes.txt"] {
            fs::write(dir.join(name), three_second_clip()).unwrap();
        }
        let first = scan_library(&dir, &[]);
        assert_eq!(first.total_count, 2);
        assert_eq!(first.clips.len(), 2);
        assert_eq!(
            first.total_bytes,
            first.clips.iter().map(|c| c.size_bytes).sum()
        );
        let mut known = first.clips.clone();
        known[0].duration_secs = Some(99.0);
        let second = scan_library(&dir, &known);
        assert_eq!(second.clips[0].duration_secs, Some(99.0));
        assert_eq!(scan_library(&dir.join("missing"), &[]).total_count, 0);
        fs::remove_dir_all(&dir).unwrap();
    }
}
