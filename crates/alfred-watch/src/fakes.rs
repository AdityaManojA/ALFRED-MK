//! A small Memory, Vision and Search for this crate's tests.

use std::sync::Arc;

use alfred_core::services::{Capture, Memory, NewsItem, OcrLine, Search, Vision};
use alfred_core::testkit::TestBed;
use alfred_core::{AlfredError, Res, Value, json};
use parking_lot::Mutex;

pub struct FakeMemory(pub Mutex<Value>);
impl Memory for FakeMemory {
    fn get(&self, _: &str, _: &str) -> Option<String> {
        None
    }
    fn save(&self, _: &str, _: &str, _: &str) -> Res<String> {
        Ok(String::new())
    }
    fn forget(&self, _: &str, _: &str) -> Res<bool> {
        Ok(false)
    }
    fn search(&self, _: &str, _: usize) -> Vec<(String, String, String)> {
        vec![]
    }
    fn prompt_block(&self) -> String {
        String::new()
    }
    fn section(&self, name: &str, default: Value) -> Value {
        self.0.lock().get(name).cloned().unwrap_or(default)
    }
    fn set_section(&self, name: &str, value: Value) -> Res<()> {
        self.0.lock()[name] = value;
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeVision {
    pub shots: Mutex<usize>,
    pub error: Mutex<Option<String>>,
    pub same: Mutex<bool>,
    pub off: Mutex<bool>,
}
impl Vision for FakeVision {
    fn screen(&self, _: u32) -> Res<Capture> {
        *self.shots.lock() += 1;
        match self.error.lock().clone() {
            Some(e) => Err(AlfredError::user(e)),
            None => {
                Ok(Capture { jpeg: b"jpeg".to_vec(), context: "App: Xcode".into(), ..Default::default() })
            }
        }
    }
    fn screen_off(&self) -> bool {
        *self.off.lock()
    }
    fn same(&self, _: &[u8], _: &[u8]) -> bool {
        *self.same.lock()
    }
    fn camera(&self) -> Res<Capture> {
        Err(AlfredError::unsupported())
    }
    fn close_camera(&self) -> String {
        String::new()
    }
    fn ocr(&self, _: &[u8]) -> Res<Vec<OcrLine>> {
        Ok(vec![])
    }
}

pub struct FakeSearch {
    pub calls: Mutex<Vec<String>>,
    pub title: Mutex<String>,
    pub offline: Mutex<bool>,
}
impl Search for FakeSearch {
    fn web(&self, _: &str, _: &str) -> Res<String> {
        Ok(String::new())
    }
    fn news(&self, query: &str, _: usize) -> Res<Vec<NewsItem>> {
        self.calls.lock().push(query.into());
        if *self.offline.lock() {
            return Err(AlfredError::user("offline"));
        }
        if self.title.lock().is_empty() {
            return Ok(vec![]);
        }
        Ok(vec![NewsItem { title: self.title.lock().clone(), source: "Wire".into(), ..Default::default() }])
    }
}

pub struct Fakes {
    pub memory: Arc<FakeMemory>,
    pub vision: Arc<FakeVision>,
    pub search: Arc<FakeSearch>,
}

pub fn fill(bed: &TestBed) -> Fakes {
    let fakes = Fakes {
        memory: Arc::new(FakeMemory(Mutex::new(json!({})))),
        vision: Arc::default(),
        search: Arc::new(FakeSearch {
            calls: Mutex::default(),
            title: Mutex::new("First headline".into()),
            offline: Mutex::default(),
        }),
    };
    bed.services.memory.set(fakes.memory.clone());
    bed.services.vision.set(fakes.vision.clone());
    bed.services.search.set(fakes.search.clone());
    fakes
}
