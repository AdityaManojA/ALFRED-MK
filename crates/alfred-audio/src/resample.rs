//! Rate conversion.
use alfred_core::{AlfredError, Res};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};

/// Mono, in fixed blocks of about 20 ms. Allocates only in new().
pub struct Converter {
    fft: Fft<f32>,
    pub block_in: usize,
    pub block_out: usize,
    /// Seconds of audio it can hold back.
    pub delay_s: f64,
}
impl Converter {
    /// None when the rates are equal.
    pub fn new(from: u32, to: u32) -> Res<Option<Self>> {
        if from == to {
            return Ok(None);
        }
        let block = (from as usize / 50).max(1);
        let fft = Fft::new(from as usize, to as usize, block, 1, FixedSync::Both)
            .map_err(|e| AlfredError::user(format!("cannot convert {from} Hz to {to} Hz: {e}")))?;
        let (block_in, block_out) = (fft.input_frames_next(), fft.output_frames_next());
        let delay_s = (block_out + fft.output_delay()) as f64 / f64::from(to);
        Ok(Some(Self { fft, block_in, block_out, delay_s }))
    }
    /// `input` holds block_in samples, `out` block_out. Silence if that is not so.
    pub fn convert(&mut self, input: &[f32], out: &mut [f32]) {
        let (n, m) = (input.len(), out.len());
        let done = match (InterleavedSlice::new(input, 1, n), InterleavedSlice::new_mut(&mut *out, 1, m)) {
            (Ok(from), Ok(mut to)) => self.fft.process_into_buffer(&from, &mut to, None).is_ok(),
            _ => false,
        };
        if !done {
            out.fill(0.0);
        }
    }
    pub fn reset(&mut self) {
        self.fft.reset();
    }
}

pub fn to_i16(x: f32) -> i16 {
    (x * 32768.0).round() as i16 // `as` saturates, and NaN is 0
}
pub fn to_f32(x: i16) -> f32 {
    f32::from(x) / 32768.0
}
