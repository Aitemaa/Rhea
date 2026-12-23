//! Background threads that keep disk I/O off the capture thread.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};

use rhea_core::{EncodedPacket, TrackKind};
use rhea_mux::FragmentedMp4Writer;

/// Streams packets into a fragmented MP4; dropping it finalizes the file.
pub struct RecordingSink {
    tx: Option<Sender<EncodedPacket>>,
    worker: Option<JoinHandle<()>>,
}

impl RecordingSink {
    pub fn spawn<W: Write + Send + 'static>(mut writer: FragmentedMp4Writer<W>) -> Self {
        let (tx, rx) = mpsc::channel::<EncodedPacket>();
        let worker = thread::spawn(move || {
            for pkt in rx {
                let _ = match pkt.track {
                    TrackKind::Video => writer.write_video_packet(&pkt),
                    TrackKind::AudioDesktop | TrackKind::AudioMic => {
                        writer.write_audio_packet(&pkt)
                    }
                };
            }
            let _ = writer.finish();
        });
        Self {
            tx: Some(tx),
            worker: Some(worker),
        }
    }

    pub fn write(&self, pkt: &EncodedPacket) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(pkt.clone());
        }
    }
}

impl Drop for RecordingSink {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Plain-text capture health log, restarted with every capture session.
pub struct CaptureLog {
    tx: Option<Sender<String>>,
}

impl CaptureLog {
    pub fn create(path: &Path) -> Self {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(file) = File::create(path) else {
            return Self { tx: None };
        };
        let (tx, rx) = mpsc::channel::<String>();
        thread::spawn(move || {
            let mut out = BufWriter::new(file);
            for line in rx {
                let _ = writeln!(out, "{line}");
                let _ = out.flush();
            }
        });
        Self { tx: Some(tx) }
    }

    pub fn line(&self, text: String) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rhea_core::VideoCodec;
    use rhea_mux::{VideoColor, VideoTrackConfig};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn dropping_the_sink_writes_every_queued_packet() {
        let buf = SharedBuf::default();
        let sink = RecordingSink::spawn(FragmentedMp4Writer::new(
            buf.clone(),
            VideoTrackConfig {
                codec: VideoCodec::H264,
                width: 64,
                height: 64,
                fps: 60,
                color: VideoColor::Unspecified,
            },
        ));
        let idr =
            crate::h264_ipcm::encode_bgra_idr_annex_b(&[0x20; 64 * 64 * 4], 64, 64, 64, 64, 0);
        for i in 0..50u64 {
            sink.write(&EncodedPacket {
                track: TrackKind::Video,
                pts_us: i * 16_667,
                dts_us: i * 16_667,
                duration_us: 16_667,
                is_keyframe: true,
                data: idr.clone().into(),
            });
        }
        drop(sink);
        let bytes = buf.0.lock().unwrap();
        assert_eq!(bytes.windows(4).filter(|w| w == b"moof").count(), 50);
    }
}
