//! Device names and matching, level maths, and the list of extra listeners.
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use alfred_core::Res;
use alfred_core::audio::{AudioDevices, DeviceKind, TapFn};
use alfred_core::platform::Guarded;
use parking_lot::Mutex;

use crate::backend::Backend;

const LEVEL_FLOOR: f64 = 60.0; // int16 RMS at or below this is room noise: level 0
const LEVEL_FULL: f64 = 2600.0; // int16 RMS that reads as level 1

/// 0..1 loudness of `n` int16 samples from the sum of their squares.
pub fn loudness(sum_of_squares: f64, n: usize) -> f32 {
    if n == 0 {
        return 0.0;
    }
    let rms = (sum_of_squares / n as f64).sqrt();
    ((rms - LEVEL_FLOOR) / (LEVEL_FULL - LEVEL_FLOOR)).clamp(0.0, 1.0) as f32
}
pub fn level(pcm: &[i16]) -> f32 {
    loudness(pcm.iter().map(|&s| f64::from(s).powi(2)).sum(), pcm.len())
}

pub fn config_key(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Input => "input_device",
        DeviceKind::Output => "output_device",
    }
}
pub fn word(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Input => "input",
        DeviceKind::Output => "output",
    }
}
/// The saved device: exact name, then a 24-character prefix. None means the system default.
pub fn resolve(saved: &str, names: &[String]) -> Option<String> {
    if saved.is_empty() {
        return None;
    }
    let same_start = |n: &&String| n.chars().take(24).eq(saved.chars().take(24));
    names.iter().find(|n| *n == saved).or_else(|| names.iter().find(same_start)).cloned()
}

pub struct Devices(pub Arc<dyn Backend>);
impl AudioDevices for Devices {
    // shortcut: two devices with one name show once and the first is used; upgrade to device ids
    // if someone owns such a pair.
    fn list(&self, kind: DeviceKind) -> Res<Vec<String>> {
        let mut seen = HashSet::new();
        Ok(self.0.names(kind)?.into_iter().filter(|n| seen.insert(n.clone())).collect())
    }
}

/// Runs one listener; its panic must not reach the audio system or the other listeners.
pub fn guarded(f: impl FnOnce()) {
    let _ = catch_unwind(AssertUnwindSafe(f));
}

type List = Arc<Vec<(u64, TapFn)>>;
#[derive(Default)]
pub struct Taps {
    list: Mutex<List>,
    next: AtomicU64,
}
impl Taps {
    pub fn add(self: &Arc<Self>, f: TapFn) -> Guarded {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        Arc::make_mut(&mut *self.list.lock()).push((id, f));
        let taps = Arc::downgrade(self);
        Guarded {
            undo: Some(Box::new(move || {
                if let Some(taps) = taps.upgrade() {
                    Arc::make_mut(&mut *taps.list.lock()).retain(|t| t.0 != id);
                }
            })),
        }
    }
    pub fn now(&self) -> List {
        self.list.lock().clone()
    }
    /// For the audio thread: keeps the old list when someone is changing it right now.
    pub fn refresh(&self, cached: &mut List) {
        if let Some(list) = self.list.try_lock()
            && !Arc::ptr_eq(&list, cached)
        {
            *cached = list.clone();
        }
    }
}
pub fn tell(taps: &List, pcm: &[i16]) {
    for (_, f) in taps.iter() {
        guarded(|| f(pcm));
    }
}
