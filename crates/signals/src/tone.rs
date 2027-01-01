//! A short, damped alert. Scale samples locally and leave mixer levels alone.
const RATE: u32 = 24_000;
const SAMPLES: u32 = RATE * 14 / 100;

pub(super) fn wave(volume: f64) -> Vec<u8> {
    let size = SAMPLES * 2;
    let mut bytes = Vec::with_capacity(44 + size as usize);
    bytes.extend(b"RIFF");
    bytes.extend((36 + size).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes()); // PCM
    bytes.extend(1u16.to_le_bytes()); // mono
    bytes.extend(RATE.to_le_bytes());
    bytes.extend((RATE * 2).to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(size.to_le_bytes());
    for i in 0..SAMPLES {
        let t = f64::from(i) / f64::from(RATE);
        let strike = (t / 0.003).min(1.) * (-32. * t).exp();
        let release = (f64::from(SAMPLES - 1 - i) / 240.).min(1.);
        let phase = t * std::f64::consts::TAU * 880.;
        let sample =
            14_000. * volume * strike * release * (phase.sin() + 0.2 * (2.7 * phase).sin());
        bytes.extend((sample.round() as i16).to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_pcm_has_a_complete_header_silent_edges_and_linear_volume() {
        let full = wave(1.);
        let half = wave(0.5);
        let field = |start| u32::from_le_bytes(full[start..start + 4].try_into().unwrap());
        assert_eq!(&full[..4], b"RIFF");
        assert_eq!(&full[8..16], b"WAVEfmt ");
        assert_eq!(field(4) as usize + 8, full.len());
        assert_eq!(field(24), 24_000);
        assert_eq!(field(40), 6_720);
        assert_eq!(field(40) as usize + 44, full.len());
        assert_eq!(&full[44..46], &[0, 0]);
        assert_eq!(&full[full.len() - 2..], &[0, 0]);
        assert!(wave(0.)[44..].iter().all(|b| *b == 0));
        let mut peak = 0;
        for (a, b) in full[44..].chunks_exact(2).zip(half[44..].chunks_exact(2)) {
            let read = |s: &[u8]| i32::from(i16::from_le_bytes(s.try_into().unwrap()));
            peak = peak.max(read(a).abs());
            assert!((read(a) - 2 * read(b)).abs() <= 1);
        }
        assert!((8_000..18_000).contains(&peak));
    }
}
