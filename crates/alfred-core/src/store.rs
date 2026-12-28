//! Atomic JSON files and the undo stack. All user data goes through here.
use std::io::{ErrorKind, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::ReentrantMutex;
use serde::Serialize;
use serde_json::Value;

use crate::paths::Paths;
use crate::{AlfredError, Res};

pub const MAX_UNDO: usize = 10;

/// mkdir parents; write "<name>.tmp-<pid>-<n>" beside it; fsync; rename. PermissionDenied, and
/// a file in use on Windows, is retried 5 times, 50 ms apart. Leaves no temp file behind. Keeps the target's file mode.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Res<()> {
    static N: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().ok_or_else(|| AlfredError::internal("no file name"))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = name.to_os_string();
    tmp.push(format!(".tmp-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let tmp = path.with_file_name(tmp);
    let done = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        if let Ok(old) = std::fs::metadata(path) {
            f.set_permissions(old.permissions())?;
        }
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        for attempt in 0.. {
            match std::fs::rename(&tmp, path) {
                // Windows: a reader has the target open, or a virus scanner the new file (32, sharing violation)
                Err(e)
                    if attempt < 5
                        && (e.kind() == ErrorKind::PermissionDenied
                            || (cfg!(windows) && e.raw_os_error() == Some(32))) =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                other => return other,
            }
        }
        Ok(())
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(done?)
}
/// Pretty JSON like Python's json.dump(ensure_ascii=False, indent=n) plus a trailing newline.
pub fn atomic_write_json(path: &Path, value: &Value, indent: usize) -> Res<()> {
    let pad = vec![b' '; indent];
    let mut out = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(&pad);
    value.serialize(&mut serde_json::Serializer::with_formatter(&mut out, fmt))?;
    out.push(b'\n');
    atomic_write(path, &out)
}
/// default when the file is missing, unparsable, or not the same JSON type as default. A
/// leading BOM is accepted. quarantine renames a damaged file "<stem>.damaged-<ns>.<ext>".
/// A file that exists but cannot be read is an Err: reading it as empty would wipe it.
pub fn read_json(path: &Path, default: Value, quarantine: bool) -> Res<Value> {
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(default),
        Err(e) => return Err(e.into()),
    };
    let body = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
    if let Ok(v) = serde_json::from_slice::<Value>(body)
        && std::mem::discriminant(&v) == std::mem::discriminant(&default)
    {
        return Ok(v);
    }
    if quarantine {
        let ns = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let part = |p: Option<&std::ffi::OsStr>| p.unwrap_or_default().to_string_lossy().into_owned();
        let bad = format!("{}.damaged-{ns}.{}", part(path.file_stem()), part(path.extension()));
        std::fs::rename(path, path.with_file_name(bad))?; // failing here keeps the file from being overwritten
    }
    Ok(default)
}

/// "long_term.json" -> "long_term.good.json"
pub fn good(path: &Path) -> PathBuf {
    path.with_extension("good.json")
}

pub type UndoFn = Box<dyn FnOnce() -> String + Send>;

type Undo = Arc<ReentrantMutex<std::cell::RefCell<Vec<(String, UndoFn)>>>>;
/// One reentrant lock covers every read-modify-write and the undo stack.
pub struct Store {
    paths: Paths,
    undo: Undo,
}

impl Store {
    pub fn new(paths: Paths) -> Self {
        Self { paths, undo: Undo::default() }
    }
    /// read_json with quarantine; a damaged file is replaced by its last good copy, if it has one. A
    /// missing file stays missing: someone deleted it on purpose.
    fn read(&self, path: &Path, default: Value) -> Res<Value> {
        let was = path.is_file();
        let found = read_json(path, default.clone(), true)?;
        if !was || path.exists() {
            return Ok(found);
        }
        match read_json(&good(path), default, false) {
            Ok(kept) if kept != found => {
                atomic_write_json(path, &kept, 2)?;
                log::warn!("a damaged file was replaced by its last good copy");
                Ok(kept)
            }
            _ => Ok(found),
        }
    }
    /// Named store ~/.alfred/<name>.json. Quarantines damage.
    pub fn load(&self, name: &str, default: Value) -> Res<Value> {
        self.load_file(&self.paths.store_file(name), default)
    }
    /// Under one lock: load, edit in place, save only if changed (indent 2). A non-empty label
    /// pushes an undo entry that restores the previous content. Returns what edit returned.
    pub fn change<R>(
        &self,
        name: &str,
        default: Value,
        label: &str,
        edit: impl FnOnce(&mut Value) -> R,
    ) -> Res<R> {
        self.change_file(&self.paths.store_file(name), default, 2, label, edit)
    }
    pub fn load_file(&self, path: &Path, default: Value) -> Res<Value> {
        let _held = self.undo.lock();
        self.read(path, default)
    }
    pub fn change_file<R>(
        &self,
        path: &Path,
        default: Value,
        indent: usize,
        label: &str,
        edit: impl FnOnce(&mut Value) -> R,
    ) -> Res<R> {
        let _held = self.undo.lock();
        let before = self.read(path, default)?;
        let mut data = before.clone();
        let result = edit(&mut data);
        if data != before {
            atomic_write_json(path, &data, indent)?;
            // shortcut: memory only, drop the condition to protect every store (clipboard history would
            // then exist twice)
            if path == self.paths.memory_file()
                && let Err(e) = std::fs::copy(path, good(path))
            // keeps the file mode
            {
                log::warn!("the memory copy was not written: {e}");
            }
            if !label.is_empty() {
                let (path, said): (PathBuf, String) = (path.into(), label.chars().take(120).collect());
                self.push_undo(
                    label,
                    Box::new(move || match atomic_write_json(&path, &before, indent) {
                        Ok(()) => format!("Undone: {said}"),
                        Err(e) => {
                            log::error!("undo failed: {e}");
                            format!("I could not undo {said}.")
                        }
                    }),
                );
            }
        }
        Ok(result)
    }

    /// f undoes one action and returns a sentence. LIFO, depth MAX_UNDO, label cut to 120 chars.
    pub fn push_undo(&self, label: &str, f: UndoFn) {
        let held = self.undo.lock();
        let mut stack = held.borrow_mut();
        stack.push((label.chars().take(120).collect(), f));
        let extra = stack.len().saturating_sub(MAX_UNDO);
        stack.drain(..extra);
    }
    /// Runs the newest entry; "Nothing to undo." when there is none. Never fails.
    pub fn undo(&self) -> String {
        let held = self.undo.lock();
        let top = held.borrow_mut().pop();
        match top {
            Some((label, f)) => match catch_unwind(AssertUnwindSafe(f)) {
                Ok(said) if !said.is_empty() => said,
                Ok(_) => format!("Undone: {label}"),
                Err(_) => format!("I could not undo {label}."),
            },
            None => "Nothing to undo.".into(),
        }
    }
    /// Drops the entries whose label begins like this: what they would bring back must stay gone.
    pub fn drop_undo(&self, prefix: &str) {
        self.undo.lock().borrow_mut().retain(|(label, _)| !label.starts_with(prefix));
    }
    pub fn undo_labels(&self) -> Vec<String> {
        self.undo.lock().borrow().iter().map(|(l, _)| l.clone()).collect()
    }
}

/// Forgiving readers for the loosely shaped files already on disk.
pub trait JsonExt {
    /// "" when absent or not a string.
    fn s(&self, key: &str) -> &str;
    /// 0.0 when absent; numeric strings are parsed.
    fn n(&self, key: &str) -> f64;
    fn b(&self, key: &str) -> bool;
    /// The value as an object / array, replacing it with an empty one if it is something else.
    fn obj(&mut self) -> &mut serde_json::Map<String, Value>;
    fn arr(&mut self) -> &mut Vec<Value>;
}
impl JsonExt for Value {
    fn s(&self, key: &str) -> &str {
        self.get(key).and_then(Value::as_str).unwrap_or("")
    }
    fn n(&self, key: &str) -> f64 {
        match self.get(key) {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
            Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
            _ => 0.0,
        }
    }
    fn b(&self, key: &str) -> bool {
        self.get(key).and_then(Value::as_bool).unwrap_or(false)
    }
    fn obj(&mut self) -> &mut serde_json::Map<String, Value> {
        if !self.is_object() {
            *self = Value::Object(Default::default());
        }
        match self {
            Value::Object(m) => m,
            _ => unreachable!(),
        }
    }
    fn arr(&mut self) -> &mut Vec<Value> {
        if !self.is_array() {
            *self = Value::Array(vec![]);
        }
        match self {
            Value::Array(a) => a,
            _ => unreachable!(),
        }
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::TestBed;
    use serde_json::json;

    fn names(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect()
    }

    #[test]
    fn writes_like_python_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b/note.json");
        atomic_write_json(&path, &json!({"name": "Zoë", "none": [], "n": 1.0}), 2).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "{\n  \"name\": \"Zoë\",\n  \"none\": [],\n  \"n\": 1.0\n}\n");
        assert!(atomic_write(&dir.path().join("a/b/note.json/x"), b"").is_err());
        let folder = dir.path().join("a");
        assert!(atomic_write(&folder, b"x").is_err()); // a directory cannot be replaced
        assert_eq!((names(&folder), names(dir.path())), (vec!["b".to_owned()], vec!["a".to_owned()]));
        assert_eq!(names(path.parent().unwrap()), ["note.json"]);
    }

    #[test]
    fn read_json_defaults_and_quarantine() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("list.json");
        let read = |q| read_json(&path, json!([1]), q).unwrap();
        assert_eq!(read(true), json!([1])); // missing
        std::fs::write(&path, b"\xef\xbb\xbf[\"bom\"]").unwrap();
        assert_eq!(read(true), json!(["bom"]));
        std::fs::write(&path, "{\"a\": 1}").unwrap();
        assert_eq!(read(false), json!([1])); // another type
        assert!(path.exists());
        std::fs::write(&path, "{broken").unwrap();
        assert_eq!(read(true), json!([1]));
        let kept = names(dir.path());
        assert!(kept.len() == 1 && kept[0].starts_with("list.damaged-") && kept[0].ends_with(".json"));
        assert_eq!(std::fs::read_to_string(dir.path().join(&kept[0])).unwrap(), "{broken");
        assert!(read_json(dir.path(), json!({}), true).is_err()); // exists but cannot be read
    }

    #[test]
    fn a_damaged_memory_comes_back_from_its_last_good_copy() {
        let bed = TestBed::new();
        let (s, path) = (&bed.core.store, bed.core.paths.memory_file());
        let load = || s.load_file(&path, json!({})).unwrap();
        s.change_file(&path, json!({}), 2, "", |d| d["a"] = json!(1)).unwrap();
        s.change_file(&path, json!({}), 2, "", |d| d["a"] = json!(2)).unwrap();
        std::fs::write(&path, "{broken").unwrap();
        assert_eq!(load(), json!({"a": 2}));
        let kept = names(path.parent().unwrap());
        assert_eq!(kept.iter().filter(|n| n.contains(".damaged-")).count(), 1);
        assert_eq!(read_json(&path, json!({}), false).unwrap(), json!({"a": 2}));
        std::fs::remove_file(&path).unwrap(); // on purpose
        assert_eq!(load(), json!({}));
        for copy in [Some("{broken too"), None] {
            std::fs::write(&path, "{broken").unwrap();
            match copy {
                Some(text) => std::fs::write(good(&path), text).unwrap(),
                None => std::fs::remove_file(good(&path)).unwrap(),
            }
            assert_eq!(load(), json!({}));
        }
        s.change("habits", json!({}), "", |d| d["a"] = json!(1)).unwrap();
        assert!(!good(&bed.core.paths.store_file("habits")).exists());
    }

    #[test]
    fn change_saves_only_changes_and_undoes_them() {
        let bed = TestBed::new();
        let (s, path) = (&bed.core.store, bed.core.paths.store_file("habits"));
        assert!(!s.change("habits", json!({}), "peek", |d| d.is_array()).unwrap());
        assert!(!path.exists() && s.undo_labels().is_empty());
        s.change("habits", json!({}), "run", |d| d["run"] = json!([1])).unwrap();
        s.change("habits", json!({}), "", |d| d["swim"] = json!(2)).unwrap();
        s.change("habits", json!({}), &"x".repeat(300), |d| d["run"].arr().push(json!(2))).unwrap();
        assert_eq!(s.undo_labels(), ["run".to_owned(), "x".repeat(120)]);
        assert_eq!(s.undo(), format!("Undone: {}", "x".repeat(120)));
        assert_eq!(s.load("habits", json!({})).unwrap(), json!({"run": [1], "swim": 2}));
        assert_eq!((s.undo().as_str(), s.undo().as_str()), ("Undone: run", "Nothing to undo."));
        assert_eq!(s.load("habits", json!({})).unwrap(), json!({}));
    }

    #[test]
    fn undo_keeps_ten_and_survives_a_panic() {
        let bed = TestBed::new();
        let s = bed.core.store.clone();
        for n in 0..13 {
            s.push_undo(&format!("step {n}"), Box::new(move || format!("undid {n}")));
        }
        assert_eq!((s.undo_labels().len(), s.undo_labels()[0].as_str()), (MAX_UNDO, "step 3"));
        assert_eq!(s.undo(), "undid 12");
        s.push_undo("bad", Box::new(|| panic!("no")));
        s.push_undo("quiet", Box::new(String::new));
        assert_eq!((s.undo().as_str(), s.undo().as_str()), ("Undone: quiet", "I could not undo bad."));
        let again = s.clone();
        s.push_undo("nested", Box::new(move || again.undo())); // the lock is reentrant
        assert_eq!(s.undo(), "undid 11");
    }

    #[test]
    fn changes_from_many_threads_all_land() {
        let bed = TestBed::new();
        std::thread::scope(|t| {
            for _ in 0..8 {
                let s = &bed.core.store;
                t.spawn(move || {
                    for _ in 0..5 {
                        s.change("n", json!([]), "", |d| d.arr().push(json!(1))).unwrap();
                    }
                });
            }
        });
        assert_eq!(bed.core.store.load("n", json!([])).unwrap().arr().len(), 40);
    }

    #[test]
    fn json_ext_forgives() {
        let mut v = json!({"s": "x", "n": " 2.5 ", "i": 3, "b": true, "odd": 7});
        assert_eq!((v.s("s"), v.s("i"), v.n("n"), v.n("i"), v.n("s")), ("x", "", 2.5, 3.0, 0.0));
        assert!(v.b("b") && !v.b("s"));
        v["odd"].arr().push(json!(1));
        v["odd"].obj().insert("k".into(), json!(2));
        assert_eq!(v["odd"], json!({"k": 2}));
    }
}
