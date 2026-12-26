//! In-memory TTL cache over the injected clock.
use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::Value;

use crate::time::Clock;

pub struct Cache {
    clock: Arc<dyn Clock>,
    items: Mutex<HashMap<String, (f64, Value)>>,
}
impl Cache {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { clock, items: Mutex::default() }
    }
    /// Keys are "<namespace>:<rest>", e.g. "fx:AED".
    pub fn get(&self, key: &str) -> Option<Value> {
        let mut items = self.items.lock();
        if items.get(key)?.0 <= self.clock.mono() {
            items.remove(key);
            return None;
        }
        items.get(key).map(|(_, v)| v.clone())
    }
    pub fn put(&self, key: &str, value: Value, ttl_s: f64) {
        self.items.lock().insert(key.into(), (self.clock.mono() + ttl_s, value));
    }
    /// How many entries went.
    pub fn invalidate(&self, prefix: &str) -> usize {
        let mut items = self.items.lock();
        let before = items.len();
        items.retain(|k, _| !k.starts_with(prefix));
        before - items.len()
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::FakeTime;
    use serde_json::json;

    #[test]
    fn entries_expire_and_go_by_prefix() {
        let time = FakeTime::new();
        let cache = Cache::new(time.clone());
        cache.put("fx:AED", json!(2), 60.0);
        cache.put("weather:Pune", json!("rain"), 600.0);
        time.advance(59.0);
        assert_eq!(cache.get("fx:AED"), Some(json!(2)));
        time.advance(1.0);
        assert_eq!((cache.get("fx:AED"), cache.get("weather:Pune")), (None, Some(json!("rain"))));
        assert_eq!((cache.invalidate("weather:"), cache.invalidate("weather:")), (1, 0));
    }
}
