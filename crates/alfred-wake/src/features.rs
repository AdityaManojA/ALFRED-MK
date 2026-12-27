//! Mel frames and embeddings: openWakeWord's streaming AudioFeatures plus the wake model.
use alfred_core::paths::Paths;
use alfred_core::{AlfredError, Res};
use rand::{Rng, SeedableRng, rngs::StdRng};

use crate::onnx::Model;

/// One 80 ms step.
pub const FRAME: usize = 1280;
/// Samples before the frame that the mel model needs for its first window.
const OVERLAP: usize = 480;
const MELS: usize = 32;
/// Mel rows under one embedding, and the rows between two embeddings.
const WINDOW: usize = 76;
const STEP: usize = 8;
const EMBED: usize = 96;
/// Embeddings under one score.
const HISTORY: usize = 16;
const WARMUP: u32 = 5;
const NOISE_S: usize = 4;

/// Scores 80 ms frames. Python keeps 970 mel rows and 120 embeddings but reads only the newest 76
/// and 16, so only those are kept here.
pub struct WakeModel {
    mel: Model,
    embed: Model,
    score: Model,
    /// Up to OVERLAP newest samples.
    raw: Vec<f32>,
    rows: Vec<f32>,
    feats: Vec<f32>,
    warmup: u32,
}

fn keep_last(v: &mut Vec<f32>, n: usize) {
    v.drain(..v.len().saturating_sub(n));
}

impl WakeModel {
    /// The size of what the personal layer sees.
    pub const FEATS: usize = HISTORY * EMBED;
    /// The embeddings under the last score; None while the model warms up.
    pub fn feats(&self) -> Option<&[f32]> {
        (self.warmup == 0).then_some(self.feats.as_slice())
    }
    /// The embeddings after every frame of a recording. The model is then as it was before.
    pub fn replay(&mut self, audio: &[i16]) -> Res<Vec<Vec<f32>>> {
        let before = (self.raw.clone(), self.rows.clone(), self.feats.clone(), self.warmup);
        let mut out = vec![];
        for frame in audio.chunks_exact(FRAME) {
            self.predict(frame)?;
            out.push(self.feats.clone());
        }
        (self.raw, self.rows, self.feats, self.warmup) = before;
        Ok(out)
    }
    pub fn load(paths: &Paths) -> Res<Self> {
        let mut me = Self {
            score: Model::load(&paths.model("alfred.onnx"))?,
            mel: Model::load(&paths.model("melspectrogram.onnx"))?,
            embed: Model::load(&paths.model("embedding_model.onnx"))?,
            raw: vec![],
            rows: vec![1.0; WINDOW * MELS],
            feats: vec![],
            warmup: WARMUP,
        };
        // openWakeWord starts from the embeddings of noise; a fixed seed keeps runs equal
        let mut rng = StdRng::seed_from_u64(0);
        let noise = (0..NOISE_S * 16_000).map(|_| f32::from(rng.random_range(-1000i16..1000))).collect();
        let rows = me.mel_rows(noise)?;
        let windows: Vec<&[f32]> = rows.windows(WINDOW * MELS).step_by(STEP * MELS).collect();
        let newest = &windows[windows.len().saturating_sub(HISTORY)..];
        me.feats = me.embeddings(newest.concat())?;
        Ok(me)
    }

    /// Samples as they are, not scaled to -1..1.
    fn mel_rows(&mut self, samples: Vec<f32>) -> Res<Vec<f32>> {
        let mut rows = self.mel.run(&[1, samples.len()], samples)?;
        rows.iter_mut().for_each(|v| *v = *v / 10.0 + 2.0);
        Ok(rows)
    }

    fn embeddings(&mut self, windows: Vec<f32>) -> Res<Vec<f32>> {
        self.embed.run(&[windows.len() / (WINDOW * MELS), WINDOW, MELS, 1], windows)
    }

    /// The score of the newest 1.3 s after one more frame of FRAME samples.
    pub fn predict(&mut self, frame: &[i16]) -> Res<f32> {
        self.raw.extend(frame.iter().map(|&s| f32::from(s)));
        let new = self.mel_rows(self.raw.clone())?;
        keep_last(&mut self.raw, OVERLAP);
        self.rows.extend(new);
        keep_last(&mut self.rows, WINDOW * MELS);
        let new = self.embeddings(self.rows.clone())?;
        self.feats.extend(new);
        keep_last(&mut self.feats, HISTORY * EMBED);
        let out = self.score.run(&[1, HISTORY, EMBED], self.feats.clone())?;
        let score = *out.first().ok_or_else(|| AlfredError::internal("the wake model gave no score"))?;
        if self.warmup > 0 {
            self.warmup -= 1;
            return Ok(0.0);
        }
        Ok(score)
    }
}

/// The synthetic clip behind tests/golden: noise, a tone, silence, noise with a tone.
#[cfg(test)]
pub fn signal(n: usize) -> Vec<i16> {
    let tri = |i: usize, period: usize, amp: i64| {
        let (i, half) = (i % period, period / 2);
        let up = if i < half { i } else { period - i };
        up as i64 * 2 * amp / half as i64 - amp
    };
    let mut s: i64 = 12345;
    (0..n)
        .map(|i| {
            s = (s * 1_103_515_245 + 12345) & 0x7fff_ffff;
            let noise = (s >> 8) % 6001 - 3000;
            let v = if i < n / 4 {
                noise
            } else if i < n / 2 {
                tri(i - n / 4, 73, 8000)
            } else if i < n / 2 + n / 8 {
                0
            } else {
                noise + tri(i - n / 2 - n / 8, 31, 4000)
            };
            v as i16
        })
        .collect()
}

#[cfg(test)]
pub fn assert_close(got: &[f32], want: &serde_json::Value, tolerance: f64, what: &str) {
    let want = want.as_array().unwrap();
    assert_eq!(got.len(), want.len(), "{what}");
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        let w = w.as_f64().unwrap();
        assert!((f64::from(*g) - w).abs() < tolerance, "{what}[{i}]: {g}, Python says {w}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;

    #[test]
    fn streaming_features_and_scores_equal_openwakeword() {
        let golden: serde_json::Value =
            serde_json::from_str(include_str!("../tests/golden/wake.json")).unwrap();
        let audio = signal(40 * FRAME);
        assert_eq!(audio.iter().map(|&s| i64::from(s)).sum::<i64>(), golden["signal_sum"].as_i64().unwrap());
        let mut m = WakeModel::load(&TestBed::new().core.paths).unwrap();
        for i in 0..20 {
            let score = m.predict(&[0; FRAME]).unwrap();
            assert!(i >= 5 || score == 0.0); // the warm-up
        }
        let mut frames = golden["frames"].as_array().unwrap().iter();
        let mut next = frames.next();
        let mut scores = vec![];
        for (i, frame) in audio.chunks(FRAME).enumerate() {
            scores.push(m.predict(frame).unwrap());
            if let Some(want) = next.filter(|w| w["frame"] == i) {
                let row = |back: usize| &m.rows[(WINDOW - back) * MELS..][..MELS];
                assert_close(row(8), &want["mel_first_new"], 1e-2, "first new mel row");
                assert_close(row(1), &want["mel_last"], 1e-2, "last mel row");
                assert_close(&m.feats[(HISTORY - 1) * EMBED..], &want["embedding"], 1e-2, "embedding");
                next = frames.next();
            }
        }
        assert!(next.is_none());
        // far below the promised 0.01, because this clip scores low throughout
        assert_close(&scores, &golden["scores"], 1e-5, "score");
    }

    #[test]
    fn a_missing_model_is_named_without_its_path() {
        let gone = Paths::new("/nowhere".into(), "/nowhere".into(), "/nowhere".into(), "/nowhere".into());
        assert_eq!(WakeModel::load(&gone).err().unwrap().say, "alfred.onnx is missing");
    }
}
