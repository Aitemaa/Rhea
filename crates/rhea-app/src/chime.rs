//! The short sounds played after a clip is saved or could not be saved.

const RATE: u32 = 44_100;
const NOTE_SECS: f32 = 0.11;
const VOLUME: f32 = 0.16;

/// A 16-bit mono WAV file: two rising notes on success, two falling ones on failure.
pub fn wav(success: bool) -> Vec<u8> {
    let notes: [f32; 2] = if success {
        [880.0, 1318.5]
    } else {
        [392.0, 293.7]
    };
    let per_note = (RATE as f32 * NOTE_SECS) as u32;
    let mut samples = Vec::new();
    for hz in notes {
        for i in 0..per_note {
            let t = i as f32 / RATE as f32;
            let attack = (t / 0.004).min(1.0);
            let decay = (1.0 - t / NOTE_SECS).powi(2);
            let wave = (t * hz * std::f32::consts::TAU).sin();
            samples.push((wave * attack * decay * VOLUME * f32::from(i16::MAX)) as i16);
        }
    }

    let data_len = samples.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend(b"RIFF");
    out.extend((36 + data_len).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend(1_u16.to_le_bytes());
    out.extend(1_u16.to_le_bytes());
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 2).to_le_bytes());
    out.extend(2_u16.to_le_bytes());
    out.extend(16_u16.to_le_bytes());
    out.extend(b"data");
    out.extend(data_len.to_le_bytes());
    for sample in samples {
        out.extend(sample.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sound_is_a_well_formed_quiet_wav() {
        for success in [true, false] {
            let wav = wav(success);
            assert_eq!(&wav[..4], b"RIFF");
            let riff = u32::from_le_bytes([wav[4], wav[5], wav[6], wav[7]]);
            assert_eq!(riff as usize, wav.len() - 8);
            let peak = wav[44..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b).unsigned_abs())
                .max();
            assert!(
                peak.is_some_and(|p| (1_000..8_000).contains(&p)),
                "{peak:?}"
            );
        }
    }
}
