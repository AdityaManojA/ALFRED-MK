//! Speaker features, numerically equal to the numpy code the saved profiles were enrolled with.
use std::f64::consts::PI;

use rustfft::{FftPlanner, num_complex::Complex};

pub const MELS: usize = 80;
const FFT: usize = 512;
const WINDOW: usize = 400;
const HOP: usize = 160;
const MIN_SAMPLES: usize = 6400;

/// 80 HTK triangles as (first FFT bin, weights).
fn mel_bank() -> Vec<(usize, Vec<f64>)> {
    let top = 2595.0 * (1.0 + 8000.0 / 700.0f64).log10();
    let step = top / (MELS + 1) as f64;
    let bin = |i: usize| {
        let hz = 700.0 * (10f64.powf(i as f64 * step / 2595.0) - 1.0);
        (513.0 * hz / 16_000.0).floor() as usize
    };
    let triangle = |m: usize| {
        let (lo, mid, hi) = (bin(m), bin(m + 1), bin(m + 2));
        let up = (lo..mid).map(|k| (k - lo) as f64 / ((mid - lo) as f64 + 1e-9));
        let down = (mid..hi).map(|k| (hi - k) as f64 / ((hi - mid) as f64 + 1e-9));
        (lo, up.chain(down).collect())
    };
    (0..MELS).map(triangle).collect()
}

/// (rows, rows * 80 values): 25 ms Hamming window, 10 ms hop, log mel power, mean of each bin
/// removed. Short clips are padded with zeros to 0.4 s.
pub fn fbank(audio: &[i16]) -> (usize, Vec<f32>) {
    let mut x: Vec<f64> = audio.iter().map(|&s| f64::from(s)).collect();
    x.resize(x.len().max(MIN_SAMPLES), 0.0);
    let hamming: Vec<f64> =
        (0..WINDOW).map(|i| 0.54 - 0.46 * (2.0 * PI * i as f64 / (WINDOW - 1) as f64).cos()).collect();
    let (bank, fft) = (mel_bank(), FftPlanner::new().plan_fft_forward(FFT));
    let mut out: Vec<f64> = vec![];
    for frame in x.windows(WINDOW).step_by(HOP) {
        let mut buf: Vec<Complex<f64>> =
            frame.iter().zip(&hamming).map(|(s, w)| Complex::new(s * w, 0.0)).collect();
        buf.resize(FFT, Complex::default());
        fft.process(&mut buf);
        out.extend(bank.iter().map(|(lo, weights)| {
            let power = buf[*lo..].iter().zip(weights).map(|(c, w)| c.norm_sqr() / FFT as f64 * w);
            let sum: f64 = power.sum();
            10.0 * if sum == 0.0 { f64::EPSILON } else { sum }.log10()
        }));
    }
    let rows = out.len() / MELS;
    for bin in 0..MELS {
        let column = || (bin..rows * MELS).step_by(MELS);
        let mean = column().map(|i| out[i]).sum::<f64>() / rows as f64;
        column().for_each(|i| out[i] -= mean);
    }
    (rows, out.into_iter().map(|v| v as f32).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::{assert_close, signal};

    #[test]
    fn equals_numpy() {
        let golden: serde_json::Value =
            serde_json::from_str(include_str!("../tests/golden/speaker.json")).unwrap();
        for clip in golden["clips"].as_array().unwrap() {
            let (rows, got) = fbank(&signal(clip["samples"].as_u64().unwrap() as usize));
            assert_eq!(rows, clip["rows"]);
            for (name, row) in [("first", 0), ("mid", rows / 2), ("last", rows - 1)] {
                assert_close(&got[row * MELS..][..MELS], &clip[name], 1e-3, name);
            }
        }
    }

    #[test]
    fn shape_padding_and_silence() {
        assert_eq!(fbank(&signal(16_000)).0, 98);
        assert_eq!(fbank(&[5; 800]).0, 38);
        assert_eq!(fbank(&[]).0, 38);
        assert!(fbank(&[0; 8000]).1.iter().all(|v| v.is_finite()));
        let (rows, got) = fbank(&signal(16_000));
        for bin in 0..MELS {
            let mean = (0..rows).map(|r| got[r * MELS + bin]).sum::<f32>() / rows as f32;
            assert!(mean.abs() < 1e-3);
        }
    }
}
