//! The one settings object over config/api_keys.json. indent 4, unknown keys kept.
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use parking_lot::{Mutex, RwLock};
use serde_json::{Map, Value, json};

use crate::Res;
use crate::store::{atomic_write_json, read_json};
use crate::tool::plain;

/// Every voice of Gemini Live and Google's word for it; the first is the default.
pub const VOICES: [(&str, &str); 30] = [
    ("Charon", "informative"),
    ("Puck", "upbeat"),
    ("Kore", "firm"),
    ("Fenrir", "excitable"),
    ("Aoede", "breezy"),
    ("Zephyr", "bright"),
    ("Leda", "youthful"),
    ("Orus", "firm"),
    ("Callirrhoe", "easy-going"),
    ("Autonoe", "bright"),
    ("Enceladus", "breathy"),
    ("Iapetus", "clear"),
    ("Umbriel", "easy-going"),
    ("Algieba", "smooth"),
    ("Despina", "smooth"),
    ("Erinome", "clear"),
    ("Algenib", "gravelly"),
    ("Rasalgethi", "informative"),
    ("Laomedeia", "upbeat"),
    ("Achernar", "soft"),
    ("Alnilam", "firm"),
    ("Schedar", "even"),
    ("Gacrux", "mature"),
    ("Pulcherrima", "forward"),
    ("Achird", "friendly"),
    ("Zubenelgenubi", "casual"),
    ("Vindemiatrix", "gentle"),
    ("Sadachbia", "lively"),
    ("Sadaltager", "knowledgeable"),
    ("Sulafat", "warm"),
];
/// What the user can say he speaks, and its code; any other setting means automatic.
pub const LANGUAGES: [(&str, &str); 12] = [
    ("English", "en"),
    ("Hindi", "hi"),
    ("Spanish", "es"),
    ("French", "fr"),
    ("German", "de"),
    ("Italian", "it"),
    ("Portuguese", "pt"),
    ("Dutch", "nl"),
    ("Arabic", "ar"),
    ("Japanese", "ja"),
    ("Korean", "ko"),
    ("Chinese", "zh"),
];
/// The model for a job while none is picked, by the names of Config::model; "plan" divides a task.
/// The larger flash models (3.5 and up) took 8 to 20 s or did not answer, with a free key.
pub fn usual_model(job: &str) -> &'static str {
    match job {
        "live" => crate::link::LIVE_MODEL.trim_start_matches("models/"),
        "steps" | "plan" => "gemini-3-flash-preview",
        _ => LIGHTEST_MODEL,
    }
}
/// What lite mode uses for every job.
pub const LIGHTEST_MODEL: &str = "gemini-3.5-flash-lite";
/// Who answers when the model for a job does not, in this order, and the settings that hold them.
pub const BACKUP_MODELS: [(&str, &str); 4] = [
    ("backup_model_1", LIGHTEST_MODEL),
    ("backup_model_2", "gemini-3.1-flash-lite"),
    ("backup_model_3", "gemini-flash-lite-latest"),
    ("backup_model_4", "gemini-flash-latest"),
];
/// A key whose lower-case name contains one of these holds a secret.
pub const SECRET_WORDS: [&str; 4] = ["key", "secret", "token", "password"];

/// Defaults: the Python DEFAULTS table plus `screen_marks`, `pointer_orb`, `notch_capsule`, `look_only`,
/// `distracting_sites`, `game_mode`, `game_apps` and the shortcuts (a default beats the caller's fallback).
pub fn defaults() -> Map<String, Value> {
    let table = json!({
        "assistant_name": "Alfred", "user_name": "", "voice_name": "Charon",
        "wake_word_enabled": true, "push_to_talk_enabled": false,
        "clipboard_monitor_enabled": false, "thinking_enabled": false,
        "turn_tuning": {"enabled": false, "silence_ms": 550, "prefix_ms": 150,
                        "end_sensitivity": "high", "start_sensitivity": "default"},
        "proactive_audio": true, "media_resolution": "medium",
        "morning_brief_enabled": false, "proactive_checkins": false,
        "system_alerts": false, "wellbeing_remarks": false,
        "input_device": "", "output_device": "", "camera_index": 0,
        "ui_frosted": true, "debug_timestamps": false, "screen_marks": true, "pointer_orb": "medium",
        "notch_capsule": true, "game_mode": false, "game_apps": "Minecraft, Roblox, Dota 2, GeForce NOW",
        "suppress_other_media": true, "video_play_destination": "app",
        "city": "", "global_hotkey": "", "start_at_login": false,
        "look_only": false,
        "distracting_sites": "youtube, netflix, instagram, facebook, tiktok, reddit, twitch, x",
        "text_only": false, "duck_while_listening": false, "voice_interrupt": false,
        "language": "English", "model_live": "", "model_fast": "", "model_smart": "",
        "model_steps": "", "model_search": "", "model_plan": "", "lite_mode": false,
        "type_shortcut": "", "screen_shortcut": "rcmd+down", "window_shortcut": "",
        "notes_folder": "", "sound_effects": false,
        "notes_raw": "", "notes_context": "", "notes_research": "", "notes_projects": "",
    });
    match table {
        Value::Object(mut m) => {
            m.extend(BACKUP_MODELS.map(|(key, model)| (key.into(), model.into())));
            m
        }
        _ => Map::new(),
    }
}

pub type OnChange = Arc<dyn Fn(&[String]) + Send + Sync>;
type Sig = Option<(SystemTime, u64)>;

pub struct Config {
    path: PathBuf,
    env_key: Option<String>,
    defaults: Map<String, Value>,
    /// The file as last read, and its (mtime, size) then.
    cached: Mutex<(Sig, Map<String, Value>)>,
    listeners: RwLock<Vec<OnChange>>,
}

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
fn number(v: &Value) -> Option<f64> {
    plain(v).parse().ok().filter(|n: &f64| n.is_finite())
}

impl Config {
    /// Reads nothing until first use. env_key: the value of $GEMINI_API_KEY (tests pass None).
    pub fn new(path: PathBuf, env_key: Option<String>) -> Self {
        Self { path, env_key, defaults: defaults(), cached: Mutex::default(), listeners: RwLock::default() }
    }
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
    pub fn exists(&self) -> bool {
        self.path.exists()
    }
    // Nothing below may log while `cached` is held: the log redaction reads this object.
    fn read<R>(&self, f: impl FnOnce(&Map<String, Value>) -> R) -> R {
        let mut cached = self.cached.lock();
        let sig = self.path.metadata().ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        if sig.is_none() || sig != cached.0 {
            // An unreadable file reads as {} here; update() refuses to write over it.
            let data = match read_json(&self.path, json!({}), false) {
                Ok(Value::Object(m)) => m,
                _ => Map::new(),
            };
            *cached = (sig, data);
        }
        f(&cached.1)
    }
    /// File value, else default, else Value::Null. Re-reads when (mtime, size) changed.
    /// A missing or unparsable file reads as {}.
    pub fn get(&self, key: &str) -> Value {
        self.read(|m| m.get(key).or_else(|| self.defaults.get(key)).cloned()).unwrap_or(Value::Null)
    }
    /// Trimmed text; "" when absent or null. Numbers and booleans are rendered.
    pub fn str(&self, key: &str) -> String {
        plain(&self.get(key))
    }
    /// Python truthiness: 0, "" and null are false, any other text is true.
    pub fn flag(&self, key: &str) -> bool {
        truthy(&self.get(key))
    }
    /// Refuses while the user has "Look only" on. Before every click, key and typed text.
    pub fn may_act(&self) -> Res<()> {
        if self.flag("look_only") {
            crate::bail!("Look only is on in Settings, so I do not click or type anything.");
        }
        Ok(())
    }
    /// A number, also when it is stored as text.
    pub fn num(&self, key: &str) -> Option<f64> {
        number(&self.get(key))
    }
    /// What the file holds, without the defaults.
    pub fn all(&self) -> Map<String, Value> {
        self.read(Map::clone)
    }
    pub fn set(&self, key: &str, value: Value) -> Res<()> {
        let mut m = Map::new();
        m.insert(key.to_owned(), value);
        self.update(m)
    }
    /// Read-modify-write under a lock, atomic. Nothing changed -> no write, no callback. An
    /// unparsable file is first renamed api_keys.damaged-<ns>.json; an unreadable one is an Err.
    /// Listeners run after the lock is released.
    pub fn update(&self, changes: Map<String, Value>) -> Res<()> {
        self.edit(changes.into_iter().map(|(k, v)| (k, Some(v))).collect())
    }
    pub fn remove(&self, key: &str) -> Res<()> {
        self.edit(vec![(key.to_owned(), None)])
    }
    fn edit(&self, changes: Vec<(String, Option<Value>)>) -> Res<()> {
        let mut changed = vec![];
        {
            let mut cached = self.cached.lock();
            cached.0 = None;
            let mut data = read_json(&self.path, json!({}), true)?;
            if let Value::Object(m) = &mut data {
                for (key, value) in changes {
                    if m.get(&key) == value.as_ref() {
                        continue;
                    }
                    match value {
                        Some(v) => m.insert(key.clone(), v),
                        None => m.shift_remove(&key), // remove() would reorder the file
                    };
                    changed.push(key);
                }
            }
            if changed.is_empty() {
                return Ok(());
            }
            #[cfg(unix)]
            if cfg!(target_os = "linux") {
                use std::os::unix::fs::PermissionsExt;
                if !self.path.exists() {
                    crate::store::atomic_write(&self.path, b"{}")?; // private before a key is in it
                }
                // a disk without file modes refuses this, and must not keep the key from being saved
                let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600));
            }
            atomic_write_json(&self.path, &data, 4)?;
        }
        let listeners = self.listeners.read().clone();
        for f in listeners {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&changed))).is_err() {
                log::error!("a config listener panicked");
            }
        }
        Ok(())
    }
    pub fn on_change(&self, f: OnChange) {
        self.listeners.write().push(f);
    }

    /// gemini_api_key, GEMINI_API_KEY, api_key from the file, then the env key. "" when none.
    pub fn api_key(&self) -> String {
        let env = || self.env_key.as_ref().map(|k| k.trim().to_owned());
        self.saved_key().or_else(env).unwrap_or_default()
    }
    /// The key in the file; None while only the environment can have one.
    pub fn saved_key(&self) -> Option<String> {
        self.read(|m| {
            ["gemini_api_key", "GEMINI_API_KEY", "api_key"]
                .iter()
                .filter_map(|k| m.get(*k)?.as_str())
                .map(|k| k.trim().to_owned())
                .find(|k| !k.is_empty())
        })
    }
    pub fn is_secret(key: &str) -> bool {
        let k = key.to_lowercase();
        SECRET_WORDS.iter().any(|w| k.contains(w))
    }
    /// Every non-empty string stored under a secret-named key, and the env key (for redaction).
    pub fn secret_values(&self) -> Vec<String> {
        fn walk(m: &Map<String, Value>, out: &mut Vec<String>) {
            for (k, v) in m {
                match v {
                    Value::Object(inner) => walk(inner, out),
                    Value::String(s) if !s.trim().is_empty() && Config::is_secret(k) => {
                        out.push(s.trim().to_owned())
                    }
                    _ => {}
                }
            }
        }
        let mut out = vec![];
        self.read(|m| walk(m, &mut out));
        out.extend(self.env_key.iter().map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()));
        out
    }
    pub fn assistant_name(&self) -> String {
        Some(self.str("assistant_name")).filter(|n| !n.is_empty()).unwrap_or_else(|| "Alfred".into())
    }
    pub fn user_name(&self) -> String {
        self.str("user_name")
    }
    /// voice_name when it is one of VOICES, else "Charon".
    pub fn voice_name(&self) -> String {
        let v = self.str("voice_name");
        if VOICES.iter().any(|(name, _)| *name == v) { v } else { VOICES[0].0.into() }
    }
    /// The model the user picked for a job ("live", "fast", "smart", "steps", "search", "plan"); None: automatic.
    pub fn model(&self, job: &str) -> Option<String> {
        self.model_name(&format!("model_{job}"))
    }
    /// Cheaper and faster, and less thorough.
    pub fn lite(&self) -> bool {
        self.flag("lite_mode")
    }
    /// The models to ask for a one-shot job, in order, each once.
    pub fn models(&self, job: &str) -> Vec<String> {
        // the user's own choice for steps holds for the light ones too
        let setting = if job == "light_steps" { "steps" } else { job };
        let picked = if self.lite() { Some(LIGHTEST_MODEL.into()) } else { self.model(setting) };
        let mut all = vec![picked.unwrap_or_else(|| usual_model(job).into())];
        for model in BACKUP_MODELS.iter().filter_map(|b| self.model_name(b.0)) {
            if !all.contains(&model) {
                all.push(model);
            }
        }
        all
    }
    /// It goes into a URL, so anything but a plain name counts as none.
    fn model_name(&self, key: &str) -> Option<String> {
        let name = self.str(key);
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-');
        (!name.is_empty() && name.chars().all(plain)).then_some(name)
    }
    /// The entry of LANGUAGES the user picked; None: automatic.
    pub fn language(&self) -> Option<(&'static str, &'static str)> {
        let picked = self.str("language");
        LANGUAGES.into_iter().find(|(name, _)| *name == picked)
    }
    pub fn turn_tuning(&self) -> TurnTuning {
        let saved = self.get("turn_tuning");
        let base = &self.defaults["turn_tuning"];
        let pick = |k: &str| saved.get(k).unwrap_or(&base[k]);
        let ms = |k: &str, low: f64, high: f64, default: f64| {
            number(pick(k)).unwrap_or(default).clamp(low, high) as u32
        };
        let sense = |k: &str| match plain(pick(k)).to_lowercase() {
            v if v == "high" || v == "low" => v,
            _ => "default".into(),
        };
        TurnTuning {
            enabled: truthy(pick("enabled")),
            silence_ms: ms("silence_ms", 200.0, 3000.0, 550.0),
            prefix_ms: ms("prefix_ms", 0.0, 1000.0, 150.0),
            end_sensitivity: sense("end_sensitivity"),
            start_sensitivity: sense("start_sensitivity"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TurnTuning {
    pub enabled: bool,
    pub silence_ms: u32,           // clamped 200..=3000, default 550
    pub prefix_ms: u32,            // clamped 0..=1000, default 150
    pub end_sensitivity: String,   // "high" | "low" | "default"
    pub start_sensitivity: String, // same
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use std::fs;

    fn setup() -> (tempfile::TempDir, Config, Arc<Mutex<Vec<Vec<String>>>>) {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::new(dir.path().join("config/api_keys.json"), None);
        let seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let log = seen.clone();
        cfg.on_change(Arc::new(move |k| log.lock().push(k.to_vec())));
        (dir, cfg, seen)
    }
    fn put(cfg: &Config, text: &str) {
        fs::create_dir_all(cfg.path().parent().unwrap()).unwrap();
        fs::write(cfg.path(), text).unwrap();
    }

    #[test]
    fn defaults_apply_and_reading_creates_nothing() {
        let (_d, cfg, _) = setup();
        assert!(cfg.all().is_empty() && !cfg.exists());
        assert_eq!(cfg.get("voice_name"), "Charon");
        assert_eq!(cfg.get("nope"), Value::Null);
        assert!(cfg.flag("proactive_audio") && !cfg.flag("nope"));
        assert_eq!((cfg.num("camera_index"), cfg.str("camera_index")), (Some(0.0), "0".into()));
        assert_eq!(cfg.assistant_name(), "Alfred");
        assert!(!cfg.exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_key_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, cfg, _) = setup();
        let mode = || cfg.path().metadata().unwrap().permissions().mode() & 0o777;
        cfg.set("user_name", "Bruce".into()).unwrap();
        assert_eq!(mode(), 0o600);
        fs::set_permissions(cfg.path(), fs::Permissions::from_mode(0o664)).unwrap();
        cfg.set("user_name", "Alfred".into()).unwrap();
        assert_eq!(mode(), 0o600, "one that was open before");
    }

    #[test]
    fn update_keeps_order_and_unknown_keys() {
        let (_d, cfg, seen) = setup();
        put(&cfg, r#"{"zeta": [1, 2], "user_name": "Bruce", "city": "x", "last": 1}"#);
        let changes = json!({"user_name": "Bruce", "voice_name": "Kore", "city": "Gotham"});
        cfg.update(changes.as_object().unwrap().clone()).unwrap();
        cfg.remove("user_name").unwrap();
        cfg.remove("user_name").unwrap();
        assert_eq!(
            fs::read_to_string(cfg.path()).unwrap(),
            "{\n    \"zeta\": [\n        1,\n        2\n    ],\n    \"city\": \"Gotham\",\n    \"last\": 1,\n    \"voice_name\": \"Kore\"\n}\n"
        );
        assert_eq!(*seen.lock(), [vec!["voice_name", "city"], vec!["user_name"]]);
        assert_eq!(fs::read_dir(cfg.path().parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn no_write_when_nothing_changed() {
        let (_d, cfg, seen) = setup();
        cfg.set("voice_name", "Puck".into()).unwrap();
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(5);
        fs::File::options().write(true).open(cfg.path()).unwrap().set_modified(old).unwrap();
        cfg.set("voice_name", "Puck".into()).unwrap();
        cfg.update(Map::new()).unwrap();
        assert_eq!(cfg.path().metadata().unwrap().modified().unwrap(), old);
        assert_eq!(seen.lock().len(), 1);
    }

    #[test]
    fn rereads_and_sets_a_damaged_file_aside() {
        let (_d, cfg, _) = setup();
        cfg.set("user_name", "Bruce".into()).unwrap();
        put(&cfg, r#"{"user_name": "Selina Kyle"}"#);
        assert_eq!(cfg.user_name(), "Selina Kyle");
        put(&cfg, "{ not json");
        assert!(cfg.all().is_empty());
        cfg.set("city", "Gotham".into()).unwrap();
        let kept: Vec<_> = fs::read_dir(cfg.path().parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains("api_keys.damaged-"))
            .collect();
        assert_eq!((kept.len(), fs::read_to_string(&kept[0]).unwrap().as_str()), (1, "{ not json"));
        assert_eq!(Value::Object(cfg.all()), json!({"city": "Gotham"}));
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_file_is_never_overwritten() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, cfg, seen) = setup();
        put(&cfg, r#"{"api_key": "abc"}"#);
        fs::set_permissions(cfg.path(), fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(cfg.path()).is_ok() {
            return; // root reads everything
        }
        assert!(cfg.all().is_empty());
        assert!(cfg.set("city", "Gotham".into()).is_err());
        fs::set_permissions(cfg.path(), fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(cfg.api_key(), "abc");
        assert!(seen.lock().is_empty());
        cfg.set("city", "Gotham".into()).unwrap();
        assert_eq!(cfg.path().metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn api_key_from_file_then_env() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::new(dir.path().join("k.json"), Some(" from-env ".into()));
        assert_eq!((cfg.api_key().as_str(), cfg.saved_key()), ("from-env", None));
        cfg.set("api_key", "third".into()).unwrap();
        assert_eq!(cfg.api_key(), "third");
        put(&cfg, r#"{"api_key": "third", "GEMINI_API_KEY": "second", "gemini_api_key": "  "}"#);
        assert_eq!(cfg.api_key(), "second");
        cfg.set("gemini_api_key", " first ".into()).unwrap();
        assert_eq!(cfg.api_key(), "first");
    }

    #[test]
    fn a_job_has_its_model_and_then_the_backups_each_once() {
        let (_d, cfg, _) = setup();
        let backups = BACKUP_MODELS.map(|b| b.1.to_owned());
        assert_eq!(cfg.models("fast"), backups);
        assert_eq!(cfg.models("plan")[0], "gemini-3-flash-preview");
        assert_eq!(cfg.models("plan")[1..], backups);
        for (key, value) in
            [("model_steps", "mine"), ("backup_model_1", "mine"), ("backup_model_2", "x/../y")]
        {
            cfg.set(key, value.into()).unwrap();
        }
        cfg.set("backup_model_3", "".into()).unwrap();
        assert_eq!(cfg.models("steps"), ["mine", BACKUP_MODELS[3].1]);
        cfg.set("lite_mode", true.into()).unwrap();
        assert_eq!(cfg.models("steps"), [LIGHTEST_MODEL, "mine", BACKUP_MODELS[3].1]);
    }

    #[test]
    fn typed_getters_validate() {
        let (_d, cfg, _) = setup();
        put(
            &cfg,
            r#"{"voice_name": "Bogus", "wake_word_enabled": false, "assistant_name": null,
                "turn_tuning": {"silence_ms": 99999, "prefix_ms": "x", "enabled": 1}}"#,
        );
        assert_eq!((cfg.voice_name(), cfg.assistant_name()), ("Charon".into(), "Alfred".into()));
        assert!(!cfg.flag("wake_word_enabled"));
        let want = TurnTuning {
            enabled: true,
            silence_ms: 3000,
            prefix_ms: 150,
            end_sensitivity: "high".into(),
            start_sensitivity: "default".into(),
        };
        assert_eq!(cfg.turn_tuning(), want);
    }

    #[test]
    fn a_picked_model_must_be_a_plain_name() {
        let (_d, cfg, _) = setup();
        assert_eq!(cfg.model("fast"), None);
        for (name, ok) in [("gemini-3.5-flash", true), ("x/../y", false), ("a?key=b", false), ("A B", false)]
        {
            cfg.set("model_fast", name.into()).unwrap();
            assert_eq!(cfg.model("fast"), ok.then(|| name.to_owned()));
        }
    }

    #[test]
    fn secrets_are_found_at_any_depth() {
        let (_d, cfg, _) = setup();
        put(
            &cfg,
            r#"{"gemini_api_key": "one", "user_name": "Bruce", "api_key": "",
                "streaming": {"netflix": {"session_TOKEN": "two"}}}"#,
        );
        assert_eq!(cfg.secret_values(), ["one", "two"]);
        assert!(Config::is_secret("spotify_client_SECRET") && !Config::is_secret("user_name"));
    }
}
