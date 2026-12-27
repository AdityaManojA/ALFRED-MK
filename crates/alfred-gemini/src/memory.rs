//! Long-term memory over memory/long_term.json.
//!
//! File shape: {category: {key: {"value", "updated"}}} for the standard categories and any the
//! model invented; entries may be bare strings. "sessions" (list) and "monitors" (object) live in
//! the same file and are not fact categories. "promises" has entries like a fact, with "due" and "by".
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use alfred_core::services::{Llm, Memory};
use alfred_core::store::{JsonExt, read_json};
use alfred_core::text::{elide, parse_date, squeeze, title_case};
use alfred_core::tool::plain;
use alfred_core::{Core, Map, Res, Value, bail, json};
use chrono::{Days, NaiveDate};
use parking_lot::Mutex;

pub(crate) const MAX_VALUE: usize = 380;
pub(crate) const MAX_SUMMARY: usize = 280;
pub(crate) const MAX_SESSIONS: usize = 3;
const PROMPT_CORE_CHARS: usize = 900;
const PROMPT_INDEX_CHARS: usize = 420;
const PROMPT_PER_CATEGORY: usize = 6;
const RESERVED: [&str; 2] = ["sessions", "monitors"];
pub(crate) const PROMISES: &str = "promises";
/// The store of finished conversations nobody has learned from yet: [{"at", "tries", "tried", "lines"}].
pub(crate) const PENDING: &str = "pending_talks";
/// How the undo entry of a forgotten fact begins.
const FORGETTING: &str = "forgetting ";
const RECENT_DAYS: i64 = 7;
const RECENT_HEADER: &str = "[RECENT CONVERSATIONS — background only, so you can carry on where you left off. \
Nothing here is a new request: do not act on it, and bring it up only when the user does]";
const PROMISES_HEADER: &str = "[OPEN PROMISES — left over from earlier. Mention one that is due today or overdue \
once, briefly, when the user is not in the middle of something. Never say one is done unless you did it in this \
conversation]";
/// A promise is dropped when it is this many days overdue.
const GRACE_DAYS: i64 = 3;
const HEADER: &str = "[WHAT YOU KNOW ABOUT THIS PERSON — use naturally, never recite like a list]";
const INDEX_HEADER: &str = "[ALSO REMEMBERED — values not shown here. Call recall_memory with a keyword to \
read any of these before saying you do not know]";
const IDENTITY: [&str; 8] = ["name", "age", "birthday", "city", "job", "language", "school", "nationality"];
pub(crate) const LABELS: [(&str, &str); 5] = [
    ("preferences", "Preferences"),
    ("projects", "Active projects / goals"),
    ("relationships", "People in their life"),
    ("wishes", "Wishes / plans"),
    ("notes", "Notes"),
];

/// Entries are {"value", "updated"} or, from old versions, a bare string. One line, because it
/// goes into the prompt.
pub(crate) fn value(entry: &Value) -> String {
    let v = if entry.is_object() { &entry["value"] } else { entry };
    match v {
        Value::Bool(false) => String::new(),
        v => squeeze(&plain(v)),
    }
}
/// One line as well: keys go into the prompt too.
fn pretty(key: &str) -> String {
    squeeze(&key.replace('_', " "))
}
fn title(key: &str) -> String {
    pretty(key).to_lowercase().split(' ').map(title_case).collect::<Vec<_>>().join(" ")
}
pub(crate) fn slug(name: &str) -> String {
    squeeze(name).to_lowercase().replace(' ', "_")
}
fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The words alone, each with a space on both sides, so that contains() finds whole words.
pub(crate) fn words(text: &str) -> String {
    let lower = text.to_lowercase();
    let all: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    format!(" {} ", all.join(" "))
}
/// Whether `text` holds every word of the fact's name, or its value.
pub(crate) fn mentions(text: &str, key: &str, value: &str) -> bool {
    let (text, key, value) = (words(text), words(key), words(value));
    let every = key.split_whitespace().all(|w| text.contains(&format!(" {w} ")));
    (every && !key.trim().is_empty()) || (!value.trim().is_empty() && text.contains(&value))
}
/// Adds or changes one entry. The same value keeps its date; a promise keeps its other fields.
pub(crate) fn put(data: &mut Value, category: &str, key: &str, text: &str, today: &str) {
    // obj() also replaces a category that an old version damaged
    let items = data.obj().entry(category).or_insert_with(|| json!({})).obj();
    if items.get(key).map(value).as_deref() != Some(text) {
        let entry = items.entry(key).or_insert_with(|| json!({})).obj();
        entry.insert("value".into(), text.into());
        entry.insert("updated".into(), today.into());
    }
}
/// The day a promise is for: without one, the day after it was made.
fn due(entry: &Value) -> Option<NaiveDate> {
    parse_date(entry.s("due")).or_else(|| parse_date(entry.s("updated"))?.checked_add_days(Days::new(1)))
}
pub(crate) fn expired(entry: &Value, today: NaiveDate) -> bool {
    due(entry).is_none_or(|d| (today - d).num_days() > GRACE_DAYS)
}

pub(crate) struct Fact<'a> {
    pub category: &'a str,
    pub key: &'a str,
    pub value: String,
    pub updated: &'a str,
}
/// Every non-empty fact, in file order.
pub(crate) fn facts(data: &Map<String, Value>) -> Vec<Fact<'_>> {
    let mut out = vec![];
    for (category, items) in data.iter().filter(|(c, _)| !RESERVED.contains(&c.as_str())) {
        for (key, entry) in items.as_object().into_iter().flatten() {
            let value = value(entry);
            if !value.is_empty() {
                out.push(Fact { category, key, value, updated: entry.s("updated") });
            }
        }
    }
    out
}

pub struct LongTermMemory {
    pub(crate) core: Arc<Core>,
    /// One learning pass at a time.
    pub(crate) learning: Mutex<()>,
    /// (key, value) of what was forgotten since the start: a learning pass must not bring it back.
    pub(crate) forgotten: Arc<Mutex<Vec<(String, String)>>>,
}
impl LongTermMemory {
    pub fn new(core: Arc<Core>) -> Self {
        Self { core, learning: Mutex::default(), forgotten: Arc::default() }
    }
    fn path(&self) -> PathBuf {
        self.core.paths.memory_file()
    }
    /// The file, or nothing when it cannot be read: a locked file must not stop the connection.
    pub(crate) fn load(&self) -> Map<String, Value> {
        match self.core.store.load_file(&self.path(), json!({})) {
            Ok(Value::Object(m)) => m,
            Ok(_) => Map::new(),
            Err(e) => {
                log::error!("memory could not be read: {e}");
                Map::new()
            }
        }
    }
    pub(crate) fn change<R>(&self, edit: impl FnOnce(&mut Value) -> R) -> Res<R> {
        self.core.store.change_file(&self.path(), json!({}), 2, "", edit)
    }
    fn today(&self) -> String {
        self.core.clock.now().date().to_string()
    }
    pub(crate) fn pending(&self) -> Vec<Value> {
        let read = self.core.store.load(PENDING, json!([]));
        read.unwrap_or_else(|e| {
            log::warn!("kept conversations could not be read: {e}");
            json!([])
        })
        .arr()
        .clone()
    }
    /// Facts and promises of an older Alfred's file that this one lacks, with their dates; what is
    /// here wins. Gives (added, left out because it looks like a password or a number).
    pub(crate) fn import(&self, from: &Path) -> Res<(Vec<String>, usize)> {
        if !from.is_file() {
            bail!("There is no memory file at that path.");
        }
        let old = read_json(from, json!({}), false)?;
        let old = old.as_object().filter(|m| !m.is_empty());
        let Some(old) = old else { bail!("That is not a memory file.") };
        self.change(|data| {
            let (mut added, mut private) = (vec![], 0);
            // "notices" are the state of messages sent long ago
            for f in facts(old).into_iter().filter(|f| f.category != "notices") {
                let category = if f.category == "relationship" { "relationships" } else { f.category };
                let items = data.obj().entry(category).or_insert_with(|| json!({})).obj();
                if items.contains_key(f.key) {
                    continue;
                }
                if alfred_core::logging::looks_private(&format!("{}: {}", pretty(f.key), f.value)) {
                    private += 1;
                    continue;
                }
                items
                    .insert(f.key.into(), json!({"value": elide(&f.value, MAX_VALUE), "updated": f.updated}));
                added.push(format!("{category}/{}", f.key));
            }
            (added, private)
        })
    }
}

/// Identity in full, the newest facts within 900 characters (6 per category), then an index
/// of the keys that did not fit, so the model knows to recall them.
fn facts_block(data: &Map<String, Value>) -> String {
    let all: Vec<Fact> = facts(data).into_iter().filter(|f| f.category != PROMISES).collect();
    let (identity, mut rest): (Vec<_>, Vec<_>) = all.iter().partition(|f| f.category == "identity");
    let mut lines = vec![];
    for field in IDENTITY {
        let Some(f) = identity.iter().find(|f| f.key == field) else { continue };
        lines.push(match field {
            // an observation, not a setting: a bare "Language: X" reads as an order
            "language" => format!(
                "Has spoken to you in: {} (an observation about the past — always answer in the \
                 language of their CURRENT message)",
                f.value
            ),
            _ => format!("{}: {}", title(field), f.value),
        });
    }
    let extra = identity.iter().filter(|f| !IDENTITY.contains(&f.key));
    lines.extend(extra.map(|f| format!("{}: {}", title(f.key), f.value)));

    // standard categories first, then whatever else the model has invented
    let mut categories: Vec<&str> = LABELS.iter().map(|l| l.0).collect();
    let invented: BTreeSet<&str> = rest.iter().map(|f| f.category).collect();
    categories.extend(invented.into_iter().filter(|c| LABELS.iter().all(|l| l.0 != *c)));
    rest.sort_by_key(|f| Reverse(if f.updated.is_empty() { "0000-00-00" } else { f.updated }));
    let mut used: usize = lines.iter().map(|l| chars(l) + 1).sum();
    let mut shown: HashMap<&str, Vec<String>> = HashMap::new();
    let mut overflow: HashMap<&str, Vec<String>> = HashMap::new();
    for f in rest {
        let line = format!("  - {}: {}", title(f.key), f.value);
        let size = chars(&line) + 1;
        let group = shown.entry(f.category).or_default();
        if group.len() < PROMPT_PER_CATEGORY && used + size <= PROMPT_CORE_CHARS {
            group.push(line);
            used += size;
        } else {
            overflow.entry(f.category).or_default().push(pretty(f.key));
        }
    }
    for category in &categories {
        if let Some(group) = shown.remove(category).filter(|g| !g.is_empty()) {
            let label = LABELS.iter().find(|l| l.0 == *category);
            let label = label.map_or_else(|| title(category), |l| l.1.to_owned());
            lines.extend([String::new(), format!("{label}:")]);
            lines.extend(group);
        }
    }

    // round-robin across categories, so one big category cannot hide the others
    let queues: Vec<&Vec<String>> = categories.iter().filter_map(|c| overflow.get(c)).collect();
    let longest = queues.iter().map(|q| q.len()).max().unwrap_or(0);
    let index: Vec<&str> =
        (0..longest).flat_map(|i| queues.iter().filter_map(move |q| q.get(i))).map(String::as_str).collect();
    let mut room = PROMPT_INDEX_CHARS;
    let mut names = vec![];
    for name in &index {
        let Some(left) = room.checked_sub(chars(name) + 2) else { break };
        room = left;
        names.push(*name);
    }
    if !names.is_empty() {
        let hidden = index.len() - names.len();
        let more = if hidden > 0 { format!(" (+{hidden} more)") } else { String::new() };
        lines.extend([String::new(), INDEX_HEADER.into(), names.join(", ") + &more]);
    }
    if lines.is_empty() { String::new() } else { format!("{HEADER}\n{}\n", lines.join("\n")) }
}

/// "" when there is nothing recent. The newest conversation comes last; one that nobody has
/// summarised yet shows its last lines.
fn recent_block(data: &Map<String, Value>, pending: &[Value], today: NaiveDate) -> String {
    let recent = |entry: &Value| {
        let at = if entry.s("at").is_empty() { entry.s("date") } else { entry.s("at") };
        let days = (today - parse_date(at)?).num_days();
        (0..=RECENT_DAYS).contains(&days).then(|| squeeze(&at.replace('T', " ")))
    };
    let sessions = data.get("sessions").and_then(Value::as_array).into_iter().flatten();
    let mut lines: Vec<String> =
        sessions.filter_map(|s| Some(format!("  - {}: {}", recent(s)?, squeeze(s.s("summary"))))).collect();
    if let Some((talk, at)) = pending.last().and_then(|t| Some((t, recent(t)?))) {
        let said: Vec<&str> =
            talk["lines"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let last: Vec<String> = said[said.len().saturating_sub(4)..].iter().map(|l| elide(l, 120)).collect();
        lines.push(format!("  - {at}, how it ended: {}", last.join(" / ")));
    }
    let lines = &lines[lines.len().saturating_sub(MAX_SESSIONS)..];
    if lines.is_empty() { String::new() } else { format!("{RECENT_HEADER}\n{}\n", lines.join("\n")) }
}

/// At most 5, soonest first.
fn promises_block(data: &Map<String, Value>, today: NaiveDate) -> String {
    let all = data.get(PROMISES).and_then(Value::as_object).into_iter().flatten();
    let mut open: Vec<(NaiveDate, String)> = all
        .filter(|(_, e)| !expired(e, today) && !value(e).is_empty())
        .filter_map(|(_, e)| {
            let who = match e.s("by") {
                "assistant" => "You said you would ",
                "user" => "The user said they would ",
                _ => "Still open: ",
            };
            let day = due(e)?;
            let when = match (day - today).num_days() {
                0 => "due today".to_owned(),
                n if n < 0 => format!("overdue since {day}"),
                _ => format!("due {day}"),
            };
            Some((day, format!("  - {who}{} ({when})", value(e))))
        })
        .collect();
    open.sort();
    let lines: Vec<String> = open.into_iter().take(5).map(|p| p.1).collect();
    if lines.is_empty() { String::new() } else { format!("{PROMISES_HEADER}\n{}\n", lines.join("\n")) }
}

impl Memory for LongTermMemory {
    fn get(&self, category: &str, key: &str) -> Option<String> {
        self.load().get(&slug(category))?.as_object()?.get(key).map(value).filter(|v| !v.is_empty())
    }

    fn save(&self, category: &str, key: &str, text: &str) -> Res<String> {
        let category = Some(slug(category)).filter(|c| !c.is_empty()).unwrap_or_else(|| "notes".into());
        let (key, text) = (key.trim(), elide(text, MAX_VALUE));
        if key.is_empty() || text.is_empty() {
            bail!("A memory needs both a name and something to remember.");
        }
        if RESERVED.contains(&category.as_str()) {
            bail!("'{category}' is not a memory category.");
        }
        let today = self.today();
        self.change(|data| put(data, &category, key, &text, &today))?;
        // said again, so it may be learned again
        self.forgotten.lock().retain(|(k, v)| !mentions(&format!("{} {text}", pretty(key)), &pretty(k), v));
        Ok(format!("Remembered {}.", pretty(key)))
    }

    fn forget(&self, category: &str, key: &str) -> Res<bool> {
        let category = slug(category);
        if RESERVED.contains(&category.as_str()) {
            return Ok(false);
        }
        let gone = self.change(|data| {
            let items = data.get_mut(&category).and_then(Value::as_object_mut);
            let gone = items.and_then(|m| m.shift_remove(key)).filter(|v| !v.is_null())?;
            // a summary must not repeat it
            if let Some(sessions) = data.get_mut("sessions").and_then(Value::as_array_mut) {
                sessions.retain(|s| !mentions(s.s("summary"), &pretty(key), &value(&gone)));
            }
            Some(gone)
        })?;
        let Some(gone) = gone else { return Ok(false) };
        let was = (key.to_owned(), value(&gone));
        self.forgotten.lock().push(was.clone());
        self.core.store.change(PENDING, json!([]), "", |talks| {
            for talk in talks.arr().iter_mut().filter(|t| t.is_object()) {
                talk["lines"].arr().retain(|l| !mentions(l.as_str().unwrap_or(""), &pretty(key), &was.1));
            }
        })?;
        let (core, path, forgotten) = (self.core.clone(), self.path(), self.forgotten.clone());
        let name = pretty(key);
        // that one entry: a change_file() label would take back everything learned since
        let undo = move || {
            forgotten.lock().retain(|f| *f != was);
            let back = core.store.change_file(&path, json!({}), 2, "", |data| {
                let items = data.obj().entry(category).or_insert_with(|| json!({})).obj();
                items.entry(was.0).or_insert(gone);
            });
            match back {
                Ok(()) => format!("Remembered {name} again."),
                Err(e) => {
                    log::error!("undo failed: {e}");
                    format!("I could not undo forgetting {name}.")
                }
            }
        };
        self.core.store.push_undo(&format!("{FORGETTING}{}", pretty(key)), Box::new(undo));
        Ok(true)
    }

    /// Best matches first. An empty query lists everything.
    fn search(&self, query: &str, limit: usize) -> Vec<(String, String, String)> {
        let query = query.to_lowercase();
        let tokens: Vec<&str> =
            query.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        // one-letter words are noise, unless that is all there is (a CJK word, "C")
        let long: Vec<&str> = tokens.iter().copied().filter(|w| chars(w) > 1).collect();
        let words = if long.is_empty() { tokens } else { long };
        if words.is_empty() && !query.trim().is_empty() {
            return vec![]; // punctuation only: nothing, not everything
        }
        let data = self.load();
        let mut rows = vec![];
        for f in facts(&data) {
            let (key, value) = (pretty(f.key).to_lowercase(), f.value.to_lowercase());
            let mut score = u32::from(words.is_empty());
            for w in &words {
                score += if key == *w {
                    10
                } else if key.contains(w) {
                    6
                } else {
                    0
                };
                score += if value.contains(w) { 3 } else { 0 } + u32::from(f.category.contains(w));
            }
            if score > 0 {
                rows.push((Reverse(score), f.key, f.category, f.value));
            }
        }
        rows.sort();
        let row = |(_, key, category, value): (_, &str, &str, String)| (category.into(), key.into(), value);
        rows.into_iter().take(limit.max(1)).map(row).collect()
    }

    /// What is known, what is promised, what was talked about lately.
    fn prompt_block(&self) -> String {
        let (data, today) = (self.load(), self.core.clock.now().date());
        let lite = self.core.config.lite();
        let recent = if lite { String::new() } else { recent_block(&data, &self.pending(), today) };
        let blocks = [facts_block(&data), promises_block(&data, today), recent];
        blocks.into_iter().filter(|b| !b.is_empty()).collect::<Vec<_>>().join("\n")
    }

    fn keep_talk(&self, lines: &[String]) -> Res<()> {
        self.keep(lines)
    }
    fn learn(&self, llm: &dyn Llm) {
        // the last 30 conversations are kept, and read once lite mode is off
        if !self.core.config.lite() {
            self.learn_all(llm);
        }
    }
    fn forget_everything(&self) -> Res<()> {
        let (path, talks) = (self.path(), self.core.paths.store_file(PENDING));
        // By hand and first: change() replaces it only when the main file changes.
        match std::fs::remove_file(alfred_core::store::good(&path)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        self.core.store.change(PENDING, json!([]), "", |talks| talks.arr().clear())?;
        self.change(|data| data.obj().retain(|name, _| name == "monitors"))?;
        self.forgotten.lock().clear();
        self.core.store.drop_undo(FORGETTING); // these hold what was forgotten one by one
        // copies of damaged files hold the same things
        for (file, name) in [(&path, "long_term.damaged-"), (&talks, "pending_talks.damaged-")] {
            for entry in std::fs::read_dir(file.parent().unwrap_or(file)).into_iter().flatten().flatten() {
                if entry.file_name().to_string_lossy().starts_with(name) {
                    std::fs::remove_file(entry.path())?;
                }
            }
        }
        Ok(())
    }

    /// default when the key is absent or holds another JSON type; a Null default takes any type.
    fn section(&self, name: &str, default: Value) -> Value {
        match self.load().shift_remove(name) {
            Some(v)
                if default.is_null() || std::mem::discriminant(&v) == std::mem::discriminant(&default) =>
            {
                v
            }
            _ => default,
        }
    }
    fn set_section(&self, name: &str, value: Value) -> Res<()> {
        self.change(|data| {
            data.obj().insert(name.into(), value);
        })
    }
}

#[cfg(test)]
mod tests;
