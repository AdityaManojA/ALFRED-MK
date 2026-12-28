//! Lowers other players while Alfred speaks or listens. The saved volumes survive a crash.
use std::path::PathBuf;
use std::sync::Arc;

use alfred_core::audio::Ducker;
use alfred_core::platform::Platform;
use alfred_core::store::{atomic_write_json, read_json};
use alfred_core::{Core, Lifecycle, Map, Res, Value, json};
use parking_lot::Mutex;

const DUCK_PERCENT: u32 = 30; // players drop to this share of their own volume

pub struct MediaDucker {
    core: Arc<Core>,
    platform: Arc<dyn Platform>,
    /// Ducked now. Held across the platform calls on purpose: a restore must not overtake a
    /// duck, and nothing else ever takes this lock.
    ducked: Mutex<bool>,
}
impl MediaDucker {
    pub fn new(core: Arc<Core>, platform: Arc<dyn Platform>) -> Self {
        Self { core, platform, ducked: Mutex::new(false) }
    }
    fn file(&self) -> PathBuf {
        self.core.paths.data_file("duck_state.json")
    }
    /// {app: volume}. A damaged file or entry must not block ducking for good.
    fn saved(&self) -> Res<Map<String, Value>> {
        let Value::Object(raw) = read_json(&self.file(), json!({}), false)? else { return Ok(Map::new()) };
        let volume = |v: Value| v.as_f64().map(|v| json!(v.clamp(0.0, 100.0) as u8));
        Ok(raw.into_iter().filter_map(|(app, v)| Some((app, volume(v)?))).collect())
    }
    fn set(&self, volumes: &[(String, u8)]) {
        if volumes.is_empty() {
            return;
        }
        if let Err(e) = self.platform.set_media_volumes(volumes) {
            log::warn!("duck.volume_failed error={e}");
        }
    }
    fn lower(&self) -> Res<bool> {
        let volumes = self.platform.media_volumes();
        if volumes.is_empty() {
            return Ok(false); // no player running: touch nothing
        }
        // A leftover file holds the true originals; the live values are ducked ones.
        let mut state: Map<String, Value> = volumes.iter().map(|(a, v)| (a.clone(), json!(v))).collect();
        state.extend(self.saved()?);
        let targets: Vec<_> = volumes
            .iter()
            .map(|(app, now)| (app, now, (percent(&state[app.as_str()]) * DUCK_PERCENT / 100) as u8))
            .collect();
        atomic_write_json(&self.file(), &Value::Object(state.clone()), 2)?;
        let lower: Vec<_> = targets
            .into_iter()
            .filter(|(_, now, target)| target < *now)
            .map(|(app, _, target)| (app.clone(), target))
            .collect();
        self.set(&lower);
        Ok(true)
    }
    fn raise(&self) -> Res<()> {
        let path = self.file();
        if !path.exists() {
            return Ok(());
        }
        let saved = self.saved()?;
        // Only players still running: setting a closed one would launch it.
        let running = if saved.is_empty() { vec![] } else { self.platform.media_volumes() };
        let back: Vec<_> = saved
            .iter()
            .filter(|(app, _)| running.iter().any(|(a, _)| a == *app))
            .map(|(app, v)| (app.clone(), percent(v) as u8))
            .collect();
        self.set(&back);
        Ok(std::fs::remove_file(path)?)
    }
}
fn percent(v: &Value) -> u32 {
    v.as_u64().unwrap_or(0).min(100) as u32
}
impl Ducker for MediaDucker {
    fn duck(&self) {
        let mut ducked = self.ducked.lock();
        let wanted = ["suppress_other_media", "duck_while_listening"]; // the session knows which one applies
        if *ducked || !wanted.iter().any(|key| self.core.config.flag(key)) {
            return;
        }
        match self.lower() {
            Ok(done) => *ducked = done,
            Err(e) => log::warn!("duck.failed error={e}"),
        }
    }
    /// Also with the setting off: it may have been switched off while ducked.
    fn restore(&self) {
        let mut ducked = self.ducked.lock();
        *ducked = false;
        if let Err(e) = self.raise() {
            log::warn!("duck.restore_failed error={e}");
        }
    }
}

/// Puts back the volumes that a crash left lowered, and those still lowered at quitting.
pub struct RestoreAtStart {
    pub core: Arc<Core>,
    pub ducker: Arc<MediaDucker>,
}
impl Lifecycle for RestoreAtStart {
    fn name(&self) -> &'static str {
        "ducker"
    }
    fn start(&self) {
        let ducker = self.ducker.clone();
        self.core.workers.spawn("duck-restore", Box::new(move || ducker.restore()));
    }
    fn stop(&self) {
        self.ducker.restore();
    }
}
