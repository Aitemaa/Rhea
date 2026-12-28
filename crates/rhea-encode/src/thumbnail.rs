//! Shrinks captured frames into the small RGB previews stored inside saved clips.

use rhea_core::Thumbnail;

/// Averages a grid of samples per output pixel from a centered 16:9 crop of the source.
fn shrink(width: usize, height: usize, sample: impl Fn(usize, usize) -> [u8; 3]) -> Thumbnail {
    const GRID: usize = 3;
    let (out_w, out_h) = (Thumbnail::WIDTH as usize, Thumbnail::HEIGHT as usize);
    let (crop_w, crop_h) = if width * out_h > height * out_w {
        (height * out_w / out_h, height)
    } else {
        (width, width * out_h / out_w)
    };
    let (left, top) = ((width - crop_w) / 2, (height - crop_h) / 2);

    let mut rgb = Vec::with_capacity(Thumbnail::BYTES);
    for y in 0..out_h {
        for x in 0..out_w {
            let mut sum = [0u32; 3];
            for gy in 0..GRID {
                let sy = top + ((y * GRID + gy) * crop_h) / (out_h * GRID);
                for gx in 0..GRID {
                    let sx = left + ((x * GRID + gx) * crop_w) / (out_w * GRID);
                    for (total, value) in sum.iter_mut().zip(sample(sx, sy)) {
                        *total += u32::from(value);
                    }
                }
            }
            rgb.extend(sum.map(|total| (total / (GRID * GRID) as u32) as u8));
        }
    }
    Thumbnail { rgb }
}

pub fn from_bgra(bgra: &[u8], width: u32, height: u32) -> Option<Thumbnail> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || bgra.len() < w * h * 4 {
        return None;
    }
    Some(shrink(w, h, |x, y| {
        let i = (y * w + x) * 4;
        [bgra[i + 2], bgra[i + 1], bgra[i]]
    }))
}

/// `nv12` holds `height` luma rows followed by `height / 2` interleaved chroma rows, each
/// `pitch` bytes apart, in BT.709 limited range.
pub fn from_nv12(nv12: &[u8], pitch: usize, width: u32, height: u32) -> Option<Thumbnail> {
    let (w, h) = (width as usize, height as usize);
    if w < 2 || h < 2 || pitch < w || nv12.len() < pitch * (h + h / 2) {
        return None;
    }
    Some(shrink(w, h, |x, y| {
        let luma = (f32::from(nv12[y * pitch + x]) - 16.0) * 1.164_38;
        let chroma = pitch * (h + (y / 2).min(h / 2 - 1)) + (x & !1);
        let u = f32::from(nv12[chroma]) - 128.0;
        let v = f32::from(nv12[chroma + 1]) - 128.0;
        [
            luma + 1.792_74 * v,
            luma - 0.213_25 * u - 0.532_91 * v,
            luma + 2.112_40 * u,
        ]
        .map(|c| c.round().clamp(0.0, 255.0) as u8)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_keeps_colors_and_crops_wide_screens() {
        let (w, h) = (3440u32, 1440u32);
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..h {
            for x in 0..w {
                let edge = !(440..3000).contains(&x);
                bgra.extend(if edge {
                    [255, 0, 0, 255]
                } else {
                    [10, 20, 200, 255]
                });
            }
        }
        let thumb = from_bgra(&bgra, w, h).unwrap();
        assert_eq!(thumb.rgb.len(), Thumbnail::BYTES);
        assert!(
            thumb
                .rgb
                .as_chunks::<3>()
                .0
                .iter()
                .all(|p| *p == [200, 20, 10])
        );
    }

    #[test]
    fn nv12_converts_known_bt709_colors() {
        let (w, h, pitch) = (64usize, 36usize, 80usize);
        let frame = |y: u8, u: u8, v: u8| {
            let mut data = vec![y; pitch * h];
            for _ in 0..pitch * h / 4 {
                data.extend([u, v]);
            }
            data
        };
        let pixel = |data: &[u8]| {
            let t = from_nv12(data, pitch, w as u32, h as u32).unwrap();
            [t.rgb[0], t.rgb[1], t.rgb[2]]
        };
        assert_eq!(pixel(&frame(235, 128, 128)), [255, 255, 255]);
        assert_eq!(pixel(&frame(16, 128, 128)), [0, 0, 0]);
        let red = pixel(&frame(63, 102, 240));
        assert!(red[0] > 250 && red[1] < 5 && red[2] < 5, "{red:?}");
    }

    #[test]
    fn short_buffers_are_refused() {
        assert!(from_bgra(&[0; 16], 1920, 1080).is_none());
        assert!(from_nv12(&[0; 16], 1920, 1920, 1080).is_none());
        assert!(from_bgra(&[], 0, 0).is_none());
    }
}
