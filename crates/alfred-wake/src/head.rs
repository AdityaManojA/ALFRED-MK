//! The personal scoring layer: a logistic layer on the embeddings of the wake model, trained on how
//! people here really say the phrase. The shipped model learned from synthetic voices.
use std::path::Path;

use alfred_core::paths::Paths;
use alfred_core::store::{atomic_write_json, read_json};
use alfred_core::{AlfredError, Res};
use serde_json::json;

use crate::features::{FRAME, WakeModel};
use crate::voiceprint::{RATE, restrict, rms};

const FILE: &str = "wake_head.json";
/// Fewer clips of other talk than this teach too little: every voice would wake him.
pub const MIN_OTHER: usize = 20;
/// Quiet around a clip: the model looks back 1.3 s.
const BEFORE: usize = 2 * RATE;
const AFTER: usize = RATE;
/// Frames after the end of the phrase that count as hearing it.
const PEAK_FRAMES: usize = 5;
const ROUNDS: usize = 400;
const MOMENTUM: f64 = 0.9;
const RATE_W: f64 = 5.0;
const DECAY: f64 = 3e-4;

#[derive(Debug, Clone, PartialEq)]
pub struct Head {
    w: Vec<f32>,
    b: f64,
}
fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}
fn dot(a: &[f32], b: &[f32]) -> f64 {
    f64::from(a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>())
}

impl Head {
    /// Each side counts the same, however many examples it has.
    pub fn train(wake: &[Vec<f32>], other: &[Vec<f32>]) -> Self {
        let all: Vec<&Vec<f32>> = wake.iter().chain(other).collect();
        let (n, size) = (all.len() as f64, all[0].len());
        let mean: Vec<f64> =
            (0..size).map(|i| all.iter().map(|x| f64::from(x[i])).sum::<f64>() / n).collect();
        let spread = |i: usize| {
            let sum: f64 = all.iter().map(|x| (f64::from(x[i]) - mean[i]).powi(2)).sum();
            ((sum / n).sqrt() + 1e-6) * (size as f64).sqrt()
        };
        let scale: Vec<f64> = (0..size).map(spread).collect();
        let norm = |x: &Vec<f32>| -> Vec<f32> {
            x.iter().enumerate().map(|(i, v)| ((f64::from(*v) - mean[i]) / scale[i]) as f32).collect()
        };
        let rows: Vec<Vec<f32>> = all.into_iter().map(norm).collect();
        let (mut w, mut b) = (vec![0f32; size], 0.0);
        let mut speed = vec![0f32; size];
        for _ in 0..ROUNDS {
            let (mut pull, mut pull_b) = (vec![0f32; size], 0.0);
            for (i, x) in rows.iter().enumerate() {
                let (want, count) = if i < wake.len() { (1.0, wake.len()) } else { (0.0, other.len()) };
                let error = 0.5 / count as f64 * (sigmoid(dot(&w, x) + b) - want);
                pull_b += error;
                pull.iter_mut().zip(x).for_each(|(p, v)| *p += error as f32 * v);
            }
            for ((s, p), w) in speed.iter_mut().zip(&pull).zip(&mut w) {
                *s = MOMENTUM as f32 * *s + p + DECAY as f32 * *w;
                *w -= RATE_W as f32 * *s;
            }
            b -= pull_b;
        }
        // in terms of the raw embeddings, so that nothing else has to be kept
        let w: Vec<f32> = w.iter().zip(&scale).map(|(w, s)| (f64::from(*w) / s) as f32).collect();
        let shift: f64 = w.iter().zip(&mean).map(|(w, m)| f64::from(*w) * m).sum();
        Self { w, b: b - shift }
    }
    /// 0..1 for the embeddings under one score.
    pub fn score(&self, feats: &[f32]) -> f32 {
        sigmoid(dot(&self.w, feats) + self.b) as f32
    }

    /// None: never trained, or damaged.
    pub fn load(paths: &Paths) -> Option<Self> {
        let raw = read_json(&paths.data_file(FILE), json!({}), false).ok()?;
        let w =
            raw["w"].as_array()?.iter().map(|v| v.as_f64().map(|v| v as f32)).collect::<Option<Vec<_>>>()?;
        Some(Self { w, b: raw["b"].as_f64()? }).filter(|h| h.w.len() == WakeModel::FEATS)
    }
    pub fn save(&self, paths: &Paths) -> Res<()> {
        let path = paths.data_file(FILE);
        atomic_write_json(&path, &json!({"w": self.w, "b": self.b}), 0)?;
        restrict(&path, 0o600);
        Ok(())
    }
}

/// The embeddings after every frame of a clip with quiet around it, and the frame where its voice ends.
fn listen(model: &mut WakeModel, clip: &[i16]) -> Res<(Vec<Vec<f32>>, Option<usize>)> {
    let step = RATE / 50;
    let levels: Vec<f64> = clip.chunks_exact(step).map(rms).collect();
    let mut sorted = levels.clone();
    sorted.sort_by(f64::total_cmp);
    let voiced = (sorted.get(sorted.len() / 5).copied().unwrap_or(0.0) * 3.0).max(100.0);
    let end = levels.iter().rposition(|l| *l > voiced).map(|i| (BEFORE + (i + 1) * step) / FRAME);
    let hiss = |n: usize| (0..n).map(|i| ((i * 7919) % 201) as i16 - 100);
    let audio: Vec<i16> = hiss(BEFORE).chain(clip.iter().copied()).chain(hiss(AFTER)).collect();
    Ok((model.replay(&audio)?, end))
}
fn heard(model: &mut WakeModel, clip: &[i16]) -> Res<Vec<Vec<f32>>> {
    let (feats, end) = listen(model, clip)?;
    Ok(end.map(|e| feats.into_iter().skip(e).take(PEAK_FRAMES).collect()).unwrap_or_default())
}

/// 16 kHz mono 16 bit; anything else is skipped.
fn read_wav(path: &Path) -> Option<Vec<i16>> {
    let raw = std::fs::read(path).ok()?;
    let word = |at: usize| Some(u16::from_le_bytes(raw.get(at..at + 2)?.try_into().ok()?));
    let long = |at: usize| Some(u32::from_le_bytes(raw.get(at..at + 4)?.try_into().ok()?) as usize);
    let (mut at, mut fits) = (12, false);
    loop {
        let (name, size) = (raw.get(at..at + 4)?, long(at + 4)?);
        let body = at + 8;
        match name {
            b"fmt " => {
                fits = word(body)? == 1
                    && word(body + 2)? == 1
                    && long(body + 4)? == RATE
                    && word(body + 14)? == 16;
            }
            b"data" => {
                let data = &raw[body..raw.len().min(body.saturating_add(size))];
                return fits.then(|| alfred_core::text::pcm_from_bytes(data));
            }
            _ => {}
        }
        at = body.checked_add(size + size % 2)?;
    }
}
/// The clips the user keeps for training, in data/wakeword_samples.
fn samples(paths: &Paths, kind: &str) -> Vec<Vec<i16>> {
    let Ok(dir) = std::fs::read_dir(paths.data_file("wakeword_samples").join(kind)) else { return vec![] };
    let mut files: Vec<_> = dir.flatten().map(|f| f.path()).collect();
    files.sort();
    files.iter().filter_map(|f| read_wav(f)).collect()
}

/// The kept clips of other talk. None: too few to learn from.
pub fn other_talk(paths: &Paths) -> Option<Vec<Vec<i16>>> {
    let other = samples(paths, "negative");
    if other.len() < MIN_OTHER {
        log::info!("wake.head not trained: {} clips of other talk", other.len());
        return None;
    }
    Some(other)
}
/// Learns from the enrolment clips and the kept samples.
pub fn learn(paths: &Paths, clips: &[Vec<i16>], other: &[Vec<i16>]) -> Res<Head> {
    let mut model = WakeModel::load(paths)?;
    let (mut wake, mut talk) = (vec![], vec![]);
    for clip in clips.iter().chain(&samples(paths, "positive")) {
        wake.extend(heard(&mut model, clip)?);
    }
    for clip in other {
        talk.extend(listen(&mut model, clip)?.0);
    }
    if wake.is_empty() {
        return Err(AlfredError::internal("no voice in the wake clips"));
    }
    let head = Head::train(&wake, &talk);
    head.save(paths)?;
    log::info!("wake.head trained wake={} other={}", wake.len(), talk.len());
    Ok(head)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;
    use rand::{Rng, SeedableRng, rngs::StdRng};

    fn cluster(rng: &mut StdRng, n: usize, centre: f32) -> Vec<Vec<f32>> {
        let one = |rng: &mut StdRng| {
            let at = |i: usize| if i % 7 == 0 { centre } else { 0.0 };
            (0..WakeModel::FEATS).map(|i| at(i) + rng.random_range(-2.0f32..2.0)).collect()
        };
        (0..n).map(|_| one(rng)).collect()
    }

    #[test]
    fn it_separates_two_clusters_and_survives_the_file() {
        let (bed, mut rng) = (TestBed::new(), StdRng::seed_from_u64(1));
        let (wake, other) = (cluster(&mut rng, 20, 1.0), cluster(&mut rng, 200, -1.0));
        let head = Head::train(&wake, &other);
        let (new_wake, new_other) = (cluster(&mut rng, 50, 1.0), cluster(&mut rng, 50, -1.0));
        assert!(new_wake.iter().all(|x| head.score(x) > 0.9));
        assert!(new_other.iter().all(|x| head.score(x) < 0.1));
        assert_eq!(Head::load(&bed.core.paths), None);
        head.save(&bed.core.paths).unwrap();
        let again = Head::load(&bed.core.paths).unwrap();
        assert!((again.score(&new_wake[0]) - head.score(&new_wake[0])).abs() < 1e-4);
        std::fs::write(bed.core.paths.data_file(FILE), r#"{"w": [1, 2], "b": 0}"#).unwrap();
        assert_eq!(Head::load(&bed.core.paths), None, "of another size");
    }

    #[test]
    fn without_other_talk_nothing_is_learned() {
        let bed = TestBed::new();
        assert_eq!(other_talk(&bed.core.paths), None);
    }

    /// Five folds over the real clips. Prints counts only: they are people's voices.
    #[test]
    #[ignore = "needs data/wakeword_samples and minutes; run with --release"]
    fn bench_on_the_kept_samples() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let paths = Paths::new(root.clone(), root.clone(), root.clone(), root);
        let mut model = WakeModel::load(&paths).unwrap();
        let mut all = |kind| -> Vec<(Vec<Vec<f32>>, Option<usize>)> {
            samples(&paths, kind).iter().map(|c| listen(&mut model, c).unwrap()).collect()
        };
        let (wake, other) = (all("positive"), all("negative"));
        // two frames in a row, as the detector asks
        let best = |h: &Head, x: &[Vec<f32>]| {
            let s: Vec<f32> = x.iter().map(|f| h.score(f)).collect();
            s.windows(2).map(|p| p[0].min(p[1])).fold(0.0, f32::max)
        };
        let (mut hits, mut alarms) = (vec![], vec![]);
        for fold in 0..5 {
            let peak = |c: &(Vec<Vec<f32>>, Option<usize>)| -> Vec<Vec<f32>> {
                c.1.map(|e| c.0.iter().skip(e).take(PEAK_FRAMES).cloned().collect()).unwrap_or_default()
            };
            let train: Vec<_> =
                wake.iter().enumerate().filter(|(i, _)| i % 5 != fold).flat_map(|(_, c)| peak(c)).collect();
            let talk: Vec<_> = other
                .iter()
                .enumerate()
                .filter(|(i, _)| i % 5 != fold)
                .flat_map(|(_, c)| c.0.clone())
                .collect();
            let head = Head::train(&train, &talk);
            hits.extend(wake.iter().skip(fold).step_by(5).map(|c| best(&head, &c.0)));
            alarms.extend(other.iter().skip(fold).step_by(5).map(|c| best(&head, &c.0)));
        }
        for t in [0.5f32, 0.8, 0.9, 0.95] {
            let over = |v: &[f32]| v.iter().filter(|s| **s >= t).count();
            eprintln!("{t}: found {}/{} false {}/{}", over(&hits), hits.len(), over(&alarms), alarms.len());
        }
    }
}
