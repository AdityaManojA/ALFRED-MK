//! Profiles and scoring: CAM++ embeddings against ~/.alfred/voice_profiles.
use std::path::PathBuf;
use std::sync::Arc;

use alfred_core::paths::Paths;
use alfred_core::store::atomic_write_json;
use alfred_core::{AlfredError, Core, Res, bail};
use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::fbank::{MELS, fbank};
use crate::onnx::Model;

pub const RATE: usize = 16_000;
const DEFAULT_THRESHOLD: f64 = 0.52;

pub trait Speaker: Send + Sync {
    /// int16 mono 16 kHz -> speaker vector, not normalised.
    fn embed(&self, audio: &[i16]) -> Res<Vec<f32>>;
    /// Keeps the model in memory between calls, or lets it go.
    fn hold(&self, _on: bool) {}
}
impl<F: Fn(&[i16]) -> Res<Vec<f32>> + Send + Sync> Speaker for F {
    fn embed(&self, audio: &[i16]) -> Res<Vec<f32>> {
        self(audio)
    }
}

/// models/speaker_verifier.onnx: 28 MB and 160 ms to load, so it is held only while the wake
/// thread may need it, and otherwise loaded for one call.
pub struct Campplus {
    path: PathBuf,
    held: Mutex<Option<Model>>,
}
impl Campplus {
    pub fn new(paths: &Paths) -> Self {
        Self { path: paths.model("speaker_verifier.onnx"), held: Mutex::new(None) }
    }
}
impl Speaker for Campplus {
    fn embed(&self, audio: &[i16]) -> Res<Vec<f32>> {
        let (rows, feats) = fbank(audio);
        let shape = [1, rows, MELS];
        match &mut *self.held.lock() {
            Some(model) => model.run(&shape, feats),
            None => Model::load(&self.path)?.run(&shape, feats),
        }
    }
    fn hold(&self, on: bool) {
        // a model that does not load is reported by the check that needs it
        let model = if on { Model::load(&self.path).ok() } else { None };
        *self.held.lock() = model;
    }
}

pub fn rms(x: &[i16]) -> f64 {
    let sum: f64 = x.iter().map(|&s| f64::from(s).powi(2)).sum();
    (sum / x.len().max(1) as f64).sqrt()
}

fn dot(a: &[f32], b: &[f32]) -> f64 {
    a.iter().zip(b).map(|(x, y)| f64::from(x * y)).sum()
}

fn unit(v: &[f32]) -> Vec<f32> {
    let norm = dot(v, v).sqrt();
    v.iter().map(|x| if norm > 1e-9 { (f64::from(*x) / norm) as f32 } else { 0.0 }).collect()
}

/// Python's truth of a JSON value.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn damaged() -> AlfredError {
    AlfredError::internal("damaged voice profile")
}

/// Python's json writes NaN, which serde refuses. Read as null, the profile still counts, so a
/// damaged one keeps the voice check on instead of letting every voice in.
fn read_profile(path: &std::path::Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text.trim_start_matches('\u{feff}').replace("NaN", "null")).ok()
}

/// Cosine of `vec` and a stored vector; None when that vector is empty, zero, NaN or of another size.
fn cosine(vec: &[f32], stored: &Value) -> Res<Option<f64>> {
    let number = |n: &Value| if n.is_null() { Some(f32::NAN) } else { n.as_f64().map(|n| n as f32) };
    let numbers = stored.as_array().ok_or_else(damaged)?.iter().map(number);
    let u = unit(&numbers.collect::<Option<Vec<_>>>().ok_or_else(damaged)?);
    Ok((u.len() == vec.len() && u.iter().any(|x| *x != 0.0)).then(|| dot(vec, &u)))
}

/// 0.50 centroid + 0.35 best template + 0.15 mean of the top three templates. None when the
/// profile holds no usable vector.
fn fuse(vec: &[f32], profile: &Value) -> Res<Option<f64>> {
    let centroid = match &profile["centroid_embedding"] {
        c if truthy(c) => cosine(vec, c)?,
        _ => None,
    };
    let mut top = vec![];
    if truthy(&profile["template_embeddings"]) {
        for t in profile["template_embeddings"].as_array().ok_or_else(damaged)? {
            top.extend(cosine(vec, t)?);
        }
    }
    top.sort_by(|a, b| b.total_cmp(a));
    top.truncate(3);
    let Some(&best) = top.first() else { return Ok(centroid) };
    let mean3 = top.iter().sum::<f64>() / top.len() as f64;
    Ok(Some(match centroid {
        Some(c) => 0.50 * c + 0.35 * best + 0.15 * mean3,
        None => 0.70 * best + 0.30 * mean3,
    }))
}

/// What is wrong with a clip, or None when it is good enough to enrol from.
pub fn check_sample(x: &[i16]) -> Option<&'static str> {
    let seconds = x.len() as f64 / RATE as f64;
    let clipped = x.iter().filter(|s| i32::from(**s).abs() >= 32_700).count();
    if seconds < 0.40 {
        Some("That was too short. Say the whole phrase.")
    } else if seconds > 4.00 {
        Some("That was too long. Say only the phrase.")
    } else if rms(x) < 50.0 {
        Some("I could not hear that. Speak up a little.")
    } else if clipped as f64 > 0.01 * x.len() as f64 {
        Some("The microphone clipped. Lower the input volume.")
    } else {
        None
    }
}

/// Owner-only: a voiceprint is biometric data.
pub fn restrict(path: &std::path::Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)) {
            log::warn!("could not restrict a voice profile: {e}");
        }
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

/// Checks a clip against the enrolled profiles and writes new profiles.
pub struct Voiceprint {
    core: Arc<Core>,
    speaker: Box<dyn Speaker>,
}

impl Voiceprint {
    pub fn new(core: Arc<Core>, speaker: Box<dyn Speaker>) -> Self {
        Self { core, speaker }
    }

    /// The wake thread's start (when there is a voice to check) and end.
    pub fn hold(&self, on: bool) {
        self.speaker.hold(on);
    }

    /// Every usable profile, read from disk on each call. Damaged files are skipped, not moved.
    pub fn profiles(&self) -> Vec<Value> {
        let Ok(dir) = std::fs::read_dir(self.core.paths.voice_profiles_dir()) else { return vec![] };
        let mut files: Vec<_> = dir.flatten().map(|e| e.path()).collect();
        files.retain(|p| p.extension().is_some_and(|e| e == "json"));
        files.sort();
        let usable = |p: &Value| {
            let meta = &p["metadata"];
            let model = meta.get("model").map_or(Some("campplus"), Value::as_str);
            (truthy(&p["template_embeddings"]) || truthy(&p["centroid_embedding"]))
                && p.get("schema_version").is_none_or(|v| v.as_f64() == Some(1.0))
                && (meta.is_object() || !truthy(meta))
                && model == Some("campplus")
        };
        files.iter().filter_map(|f| read_profile(f)).filter(usable).collect()
    }

    pub fn has_profile(&self) -> bool {
        !self.profiles().is_empty()
    }

    /// (a profile matched at its own threshold, best fused score). Any failure, including a missing
    /// model or a damaged profile, is a refusal.
    pub fn verify(&self, audio: &[i16]) -> (bool, f64) {
        self.try_verify(audio).unwrap_or_else(|e| {
            log::warn!("speaker check failed: {e}");
            (false, 0.0)
        })
    }

    fn try_verify(&self, audio: &[i16]) -> Res<(bool, f64)> {
        let profiles = self.profiles();
        if profiles.is_empty() || (audio.len() as f64) < 0.30 * RATE as f64 || rms(audio) < 40.0 {
            return Ok((false, 0.0));
        }
        let vec = unit(&self.speaker.embed(audio)?);
        let (mut matched, mut best) = (false, 0.0f64);
        for profile in &profiles {
            let Some(score) = fuse(&vec, profile)? else { continue };
            let limit = match &profile["threshold"] {
                t if !truthy(t) => 0.0,
                t => t.as_f64().ok_or_else(damaged)?,
            };
            matched |= score >= if limit > 0.0 { limit } else { DEFAULT_THRESHOLD };
            best = best.max(score);
        }
        Ok((matched, best))
    }

    /// Builds and saves a profile from two or more clips of the same voice. Keeps no recording.
    pub fn enrol(&self, name: &str, samples: &[Vec<i16>]) -> Res<Value> {
        let name = Some(name.trim()).filter(|n| !n.is_empty()).unwrap_or("User");
        if samples.len() < 2 {
            bail!("I need at least two voice samples.");
        }
        for (i, sample) in samples.iter().enumerate() {
            if let Some(problem) = check_sample(sample) {
                bail!("Sample {}: {problem}", i + 1);
            }
        }
        let vecs: Res<Vec<_>> = samples.iter().map(|s| self.speaker.embed(s).map(|v| unit(&v))).collect();
        let vecs = vecs.map_err(|e| {
            log::warn!("speaker embedding failed: {e}");
            AlfredError::user("The voice model is not available.")
        })?;
        let n = vecs.len();
        let floor = match n {
            7.. => 0.32,
            4.. => 0.35,
            _ => 0.40,
        };
        let sims: Vec<f64> = (0..n)
            .flat_map(|i| (i + 1..n).map(move |j| (i, j)))
            .map(|(i, j)| dot(&vecs[i], &vecs[j]))
            .collect();
        if !sims.iter().all(|s| *s >= floor) {
            bail!("Those samples do not sound like the same voice. Please start again.");
        }
        let mean = sims.iter().sum::<f64>() / sims.len() as f64;
        let sum: Vec<f32> = (0..vecs[0].len()).map(|k| vecs.iter().map(|v| v[k]).sum()).collect();
        let profile_id = name.to_lowercase().replace(' ', "_");
        let profile = json!({
            "schema_version": 1,
            "profile_id": profile_id,
            "user_name": name,
            "enrolled_at": self.core.clock.unix(),
            "template_embeddings": vecs,
            "centroid_embedding": unit(&sum),
            "threshold": (mean * 0.85).clamp(0.48, 0.58),
            "sample_count": n,
            "metadata": {"avg_pairwise_sim": mean, "model": "campplus"},
        });
        let safe: String =
            profile_id.chars().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_')).collect();
        let dir = self.core.paths.voice_profiles_dir();
        std::fs::create_dir_all(&dir)?;
        restrict(&dir, 0o700); // before the write: the file is born with the default mode
        let path = dir.join(format!("{}.json", if safe.is_empty() { "user" } else { &safe }));
        atomic_write_json(&path, &profile, 2)?;
        restrict(&path, 0o600);
        Ok(profile)
    }
}

/// Clips and a fake embedder: sample 0 of a clip is a tag that names its vector.
#[cfg(test)]
pub mod fakes {
    use super::*;
    use alfred_core::testkit::TestBed;

    pub fn clip(seconds: f64, amp: i16, tag: i16) -> Vec<i16> {
        let mut x: Vec<i16> =
            (0..(seconds * 16_000.0) as usize).map(|i| if i % 2 == 0 { -amp } else { amp }).collect();
        x[0] = tag;
        x
    }
    /// The unit vector (cos, sin, 0), scaled: the code under test has to normalise it.
    pub fn at(cos: f32) -> Vec<f32> {
        vec![cos * 3.0, (1.0 - cos * cos).sqrt() * 3.0, 0.0]
    }
    pub fn voice(bed: &TestBed, table: &[(i16, Vec<f32>)]) -> Arc<Voiceprint> {
        let table = table.to_vec();
        let find = move |x: &[i16]| {
            let hit = table.iter().find(|(tag, _)| *tag == x[0]).map(|(_, v)| v.clone());
            hit.ok_or_else(|| AlfredError::internal("no model"))
        };
        Arc::new(Voiceprint::new(bed.core.clone(), Box::new(find)))
    }
    pub fn write_profile(bed: &TestBed, name: &str, fields: Value) -> Value {
        let mut data = json!({"schema_version": 1, "profile_id": name, "user_name": name,
            "enrolled_at": 1.0, "template_embeddings": [], "centroid_embedding": [], "threshold": 0.5,
            "sample_count": 0, "metadata": {"model": "campplus"}});
        for (k, v) in fields.as_object().unwrap() {
            data[k] = v.clone();
        }
        let path = bed.core.paths.voice_profiles_dir().join(format!("{name}.json"));
        atomic_write_json(&path, &data, 2).unwrap();
        data
    }
}

#[cfg(test)]
mod tests {
    use super::fakes::*;
    use super::*;
    use crate::features::{assert_close, signal};
    use alfred_core::testkit::TestBed;

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-5
    }

    #[test]
    fn fusion_arithmetic() {
        let score = |p: Value| fuse(&[1.0, 0.0, 0.0], &p).unwrap();
        let four = json!({"centroid_embedding": [2.0, 0, 0],
            "template_embeddings": [[0.6, 0.8, 0], [0.8, 0.6, 0], [0, 1, 0], [1, 0, 1]]});
        let top = (0.8 + 0.5f64.sqrt() + 0.6) / 3.0;
        assert!(near(score(four).unwrap(), 0.50 + 0.35 * 0.8 + 0.15 * top));
        let two = json!({"template_embeddings": [[0.6, 0.8, 0], [0.8, 0.6, 0]]});
        assert!(near(score(two).unwrap(), 0.70 * 0.8 + 0.30 * 0.7));
        assert!(near(score(json!({"centroid_embedding": [0.6, 0.8, 0]})).unwrap(), 0.6));
        assert_eq!(score(json!({})), None);
        assert_eq!(score(json!({"centroid_embedding": [1.0, 0.0]})), None); // another size
    }

    #[test]
    fn each_profile_has_its_own_threshold() {
        let bed = TestBed::new();
        let v = voice(&bed, &[(1, at(0.8)), (2, at(0.0))]);
        let (one, two) = (clip(1.0, 2000, 1), clip(1.0, 2000, 2));
        assert!(!v.has_profile() && v.verify(&one) == (false, 0.0));
        let owner = |t: f64| {
            let fields =
                json!({"centroid_embedding": [1, 0, 0], "template_embeddings": [[1, 0, 0]], "threshold": t});
            write_profile(&bed, "owner", fields)
        };
        owner(0.79);
        let (ok, score) = v.verify(&one);
        assert!(ok && near(score, 0.8));
        owner(0.81); // read again on every call
        assert!(!v.verify(&one).0);
        assert_eq!(v.verify(&two), (false, 0.0));
        write_profile(&bed, "guest", json!({"centroid_embedding": [0, 1, 0], "threshold": 0.55}));
        assert!(v.verify(&two).0);
        let (ok, score) = v.verify(&one); // guest passes with 0.6, owner is closer and fails
        assert!(ok && near(score, 0.8));
        owner(0.0); // no threshold: the default
        assert!(v.verify(&one).0);
    }

    #[test]
    fn short_quiet_or_failed_audio_is_refused() {
        let bed = TestBed::new();
        write_profile(&bed, "owner", json!({"centroid_embedding": [1, 0, 0]}));
        let v = voice(&bed, &[(1, at(1.0))]);
        assert!(v.verify(&clip(1.0, 2000, 1)).0);
        assert_eq!(v.verify(&clip(0.2, 2000, 1)), (false, 0.0));
        assert_eq!(v.verify(&clip(1.0, 10, 1)), (false, 0.0));
        assert_eq!(v.verify(&clip(1.0, 2000, 9)), (false, 0.0)); // the embedder fails
    }

    #[test]
    fn a_damaged_profile_never_matches() {
        for fields in [
            json!({"metadata": "campplus"}),
            json!({"centroid_embedding": ["a", "b", "c"]}),
            json!({"centroid_embedding": [null, null, null]}),
            json!({"template_embeddings": [[1.0, 0.0, 0.0], "x"]}),
            json!({"threshold": "high"}),
        ] {
            let bed = TestBed::new();
            write_profile(&bed, "owner", json!({"centroid_embedding": [1, 0, 0]}));
            write_profile(&bed, "owner", {
                let mut all = json!({"centroid_embedding": [1, 0, 0]});
                all.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
                all
            });
            assert!(!voice(&bed, &[(1, at(1.0))]).verify(&clip(1.0, 2000, 1)).0, "{fields}");
        }
    }

    #[test]
    fn a_nan_profile_keeps_the_voice_check_on() {
        let bed = TestBed::new();
        write_profile(&bed, "owner", json!({}));
        let path = bed.core.paths.voice_profiles_dir().join("owner.json");
        let text = r#"{"centroid_embedding": [NaN, NaN, NaN], "threshold": 0.5}"#;
        std::fs::write(&path, text).unwrap();
        let v = voice(&bed, &[(1, at(1.0))]);
        assert!(v.has_profile() && !v.verify(&clip(1.0, 2000, 1)).0);
        write_profile(&bed, "second", json!({"centroid_embedding": [1, 0, 0]}));
        assert!(v.verify(&clip(1.0, 2000, 1)).0); // and does not lock out a good one
    }

    #[test]
    fn existing_profiles_load_unchanged_and_bad_files_are_skipped() {
        let bed = TestBed::new();
        let legacy = write_profile(
            &bed,
            "master_wayne",
            json!({"user_name": "Master Wayne", "enrolled_at": 1767225600.25,
                "template_embeddings": vec![[0.1, -0.2, 0.3]; 10], "centroid_embedding": [0.1, -0.2, 0.3],
                "threshold": 0.58, "sample_count": 10,
                "metadata": {"avg_pairwise_sim": 0.7123, "model": "campplus"}}),
        );
        let dir = bed.core.paths.voice_profiles_dir();
        let before = std::fs::read(dir.join("master_wayne.json")).unwrap();
        std::fs::write(dir.join("broken.json"), "{not json").unwrap();
        std::fs::write(dir.join("list.json"), "[1, 2]").unwrap();
        write_profile(&bed, "other", json!({"centroid_embedding": [1.0], "metadata": {"model": "ecapa"}}));
        write_profile(&bed, "future", json!({"centroid_embedding": [1.0], "schema_version": 2}));
        write_profile(&bed, "empty", json!({}));
        let got = voice(&bed, &[]).profiles();
        assert_eq!(got.iter().map(Value::to_string).collect::<Vec<_>>(), [legacy.to_string()]);
        assert_eq!(std::fs::read(dir.join("master_wayne.json")).unwrap(), before);
        assert!(dir.join("broken.json").exists()); // not quarantined
    }

    #[test]
    fn sample_limits() {
        let says = |x: &[i16], part: &str| check_sample(x).unwrap().contains(part);
        assert_eq!(check_sample(&clip(0.40, 2000, 0)), None);
        assert_eq!(check_sample(&clip(4.00, 2000, 0)), None);
        assert!(
            says(&clip(0.39, 2000, 0), "short") && says(&clip(4.01, 2000, 0), "long") && says(&[], "short")
        );
        assert!(says(&clip(1.0, 49, 0), "hear") && check_sample(&clip(1.0, 51, 0)).is_none());
        let mut loud = clip(1.0, 2000, 0);
        loud[..160].fill(32767); // exactly 1 %
        assert_eq!(check_sample(&loud), None);
        loud[..176].fill(-32768);
        assert!(says(&loud, "clipped"));
    }

    #[test]
    fn enrol_rejects_bad_input_and_writes_nothing() {
        let bed = TestBed::new();
        let v = voice(&bed, &[(1, at(1.0)), (2, at(0.39))]);
        let (one, two) = (clip(1.0, 2000, 1), clip(1.0, 2000, 2));
        let err = |samples: &[Vec<i16>]| v.enrol("Bruce", samples).unwrap_err().say;
        assert_eq!(err(std::slice::from_ref(&one)), "I need at least two voice samples.");
        assert!(err(&[one.clone(), clip(0.1, 2000, 1)]).starts_with("Sample 2: That was too short."));
        assert!(err(&[one.clone(), two]).contains("same voice"));
        assert_eq!(err(&[one, clip(1.0, 2000, 9)]), "The voice model is not available.");
        assert!(!bed.core.paths.voice_profiles_dir().exists());
    }

    #[test]
    fn consistency_floor_and_threshold_limits() {
        let enrol = |count: usize, sim: f32| {
            let bed = TestBed::new();
            let mut samples = vec![clip(1.0, 2000, 1); count - 1];
            samples.push(clip(1.0, 2000, 2));
            voice(&bed, &[(1, at(1.0)), (2, at(sim))]).enrol("Bruce", &samples)
        };
        for (count, passes, fails) in [(3, 0.41, 0.39), (4, 0.36, 0.34), (7, 0.33, 0.31)] {
            assert_eq!(enrol(count, passes).unwrap()["sample_count"], count);
            assert!(enrol(count, fails).is_err());
        }
        for (sim, want) in [(0.5, 0.48), (0.62, 0.62 * 0.85), (0.9, 0.58)] {
            let p = enrol(2, sim).unwrap();
            assert!(near(p["threshold"].as_f64().unwrap(), want));
            assert!(near(p["metadata"]["avg_pairwise_sim"].as_f64().unwrap(), f64::from(sim)));
        }
    }

    #[test]
    fn a_new_profile_has_the_legacy_shape_and_verifies() {
        let bed = TestBed::new();
        let v = voice(&bed, &[(1, at(1.0)), (2, at(0.9)), (3, vec![0.0, 0.0, 1.0])]);
        let (one, two) = (clip(1.0, 2000, 1), clip(1.0, 2000, 2));
        v.enrol("  Master Wayne ", &[one.clone(), two, one.clone()]).unwrap();
        let dir = bed.core.paths.voice_profiles_dir();
        let path = dir.join("master_wayne.json");
        let saved = read_profile(&path).unwrap();
        let keys: Vec<_> = saved.as_object().unwrap().keys().cloned().collect();
        let want = "schema_version profile_id user_name enrolled_at template_embeddings \
                    centroid_embedding threshold sample_count metadata";
        assert_eq!(keys.join(" "), want);
        assert_eq!(
            (&saved["profile_id"], &saved["user_name"]),
            (&json!("master_wayne"), &json!("Master Wayne"))
        );
        assert_eq!((&saved["schema_version"], &saved["sample_count"]), (&json!(1), &json!(3)));
        assert_eq!(saved["enrolled_at"], json!(bed.core.clock.unix()));
        for v in [&saved["centroid_embedding"], &saved["template_embeddings"][1]] {
            let norm: f64 = v.as_array().unwrap().iter().map(|x| x.as_f64().unwrap().powi(2)).sum();
            assert!(near(norm, 1.0));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &std::path::Path| p.metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&path), mode(&dir)), (0o600, 0o700));
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1); // no recording, no temp file
        assert!(v.verify(&one).0 && !v.verify(&clip(1.0, 2000, 3)).0);
        assert_eq!(v.enrol("../x", &[one.clone(), one]).unwrap()["profile_id"], "../x");
        assert!(dir.join("x.json").is_file());
    }

    #[test]
    fn embeddings_equal_python() {
        let golden: Value = serde_json::from_str(include_str!("../tests/golden/speaker.json")).unwrap();
        let speaker = Campplus::new(&TestBed::new().core.paths);
        for clip in golden["clips"].as_array().unwrap() {
            let audio = signal(clip["samples"].as_u64().unwrap() as usize);
            for on in [true, false] {
                speaker.hold(on);
                assert_eq!(speaker.held.lock().is_some(), on);
                let got = unit(&speaker.embed(&audio).unwrap());
                assert_close(&got, &clip["embedding"], 1e-3, "speaker embedding");
            }
        }
    }
}
