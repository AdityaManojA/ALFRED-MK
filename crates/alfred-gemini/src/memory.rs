//! Long-term memory over memory/long_term.json.
//!
//! File shape: {category: {key: {"value", "updated"}}} for the standard categories and any the
//! model invented; entries may be bare strings. "sessions" (list) and "monitors" (object) live in
//! the same file and are not fact categories.
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use alfred_core::services::Memory;
use alfred_core::store::JsonExt;
use alfred_core::text::{elide, head, squeeze, title_case};
use alfred_core::tool::plain;
use alfred_core::{Core, Map, Res, Value, bail, json};

const MAX_VALUE: usize = 380;
const MAX_SUMMARY: usize = 280;
const MAX_SESSIONS: usize = 3;
const PROMPT_CORE_CHARS: usize = 900;
const PROMPT_INDEX_CHARS: usize = 420;
const PROMPT_PER_CATEGORY: usize = 6;
const RESERVED: [&str; 2] = ["sessions", "monitors"];
const HEADER: &str = "[WHAT YOU KNOW ABOUT THIS PERSON — use naturally, never recite like a list]";
const INDEX_HEADER: &str = "[ALSO REMEMBERED — values not shown here. Call recall_memory with a keyword to \
read any of these before saying you do not know]";
const IDENTITY: [&str; 8] = ["name", "age", "birthday", "city", "job", "language", "school", "nationality"];
const LABELS: [(&str, &str); 5] = [
    ("preferences", "Preferences"),
    ("projects", "Active projects / goals"),
    ("relationships", "People in their life"),
    ("wishes", "Wishes / plans"),
    ("notes", "Notes"),
];

/// Entries are {"value", "updated"} or, from old versions, a bare string. One line, because it
/// goes into the prompt.
fn value(entry: &Value) -> String {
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
fn slug(name: &str) -> String {
    squeeze(name).to_lowercase().replace(' ', "_")
}
fn chars(text: &str) -> usize {
    text.chars().count()
}

struct Fact<'a> {
    category: &'a str,
    key: &'a str,
    value: String,
    updated: &'a str,
}
/// Every non-empty fact, in file order.
fn facts(data: &Map<String, Value>) -> Vec<Fact<'_>> {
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
    core: Arc<Core>,
}
impl LongTermMemory {
    pub fn new(core: Arc<Core>) -> Self {
        Self { core }
    }
    fn path(&self) -> PathBuf {
        self.core.paths.memory_file()
    }
    /// The file, or nothing when it cannot be read: a locked file must not stop the connection.
    fn load(&self) -> Map<String, Value> {
        match self.core.store.load_file(&self.path(), json!({})) {
            Ok(Value::Object(m)) => m,
            Ok(_) => Map::new(),
            Err(e) => {
                log::error!("memory could not be read: {e}");
                Map::new()
            }
        }
    }
    fn change<R>(&self, edit: impl FnOnce(&mut Value) -> R) -> Res<R> {
        self.core.store.change_file(&self.path(), json!({}), 2, "", edit)
    }
    fn today(&self) -> String {
        self.core.clock.now().date().to_string()
    }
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
        self.change(|data| {
            // obj() also replaces a category that an old version damaged
            let items = data.obj().entry(category).or_insert_with(|| json!({})).obj();
            if items.get(key).map(value).as_ref() != Some(&text) {
                items.insert(key.into(), json!({"value": text, "updated": today}));
            }
        })?;
        Ok(format!("Remembered {}.", pretty(key)))
    }

    fn forget(&self, category: &str, key: &str) -> Res<bool> {
        let category = slug(category);
        if RESERVED.contains(&category.as_str()) {
            return Ok(false);
        }
        self.change(|data| {
            let items = data.get_mut(&category).and_then(Value::as_object_mut);
            items.and_then(|m| m.shift_remove(key)).is_some_and(|v| !v.is_null())
        })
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

    /// Identity in full, the newest facts within 900 characters (6 per category), then an index
    /// of the keys that did not fit, so the model knows to recall them.
    fn prompt_block(&self) -> String {
        let data = self.load();
        let all = facts(&data);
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
        let index: Vec<&str> = (0..longest)
            .flat_map(|i| queues.iter().filter_map(move |q| q.get(i)))
            .map(String::as_str)
            .collect();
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

    fn add_session_summary(&self, summary: &str, language: &str) -> Res<()> {
        let summary = squeeze(summary);
        if summary.is_empty() {
            return Ok(());
        }
        let mut entry = json!({"date": self.today(), "summary": head(&summary, MAX_SUMMARY)});
        if !language.is_empty() {
            entry["language"] = language.into();
        }
        self.change(|data| {
            let sessions = data.obj().entry("sessions").or_insert_with(|| json!([])).arr();
            sessions.push(entry);
            let extra = sessions.len().saturating_sub(MAX_SESSIONS);
            sessions.drain(..extra);
        })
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
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;

    const TODAY: &str = "2026-03-10"; // the bed's clock

    fn legacy() -> Value {
        json!({
            "identity": {"name": {"value": "Aditya", "updated": "2026-01-02"},
                         "language": "Malayalam", // bare string, old version
                         "favourite_team": {"value": "Kerala Blasters", "updated": "2026-01-03"}},
            "preferences": {"coffee": {"value": "black, no sugar", "updated": "2026-05-01"}},
            "projects": {}, "relationships": {}, "wishes": {}, "notes": {"old": "a bare note"},
            "interests": {"chess": {"value": "plays the London system", "updated": "2026-04-01"}},
            "sessions": [{"date": "2026-12-01", "summary": "talked about chess"}],
            "monitors": {"ai_news": {"topic": "AI news", "added": "2026-11-01", "last_check": "", "last_hash": ""}},
        })
    }
    fn put(bed: &TestBed, text: &str) {
        let path = bed.core.paths.memory_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    fn with(data: Value) -> (TestBed, LongTermMemory) {
        let bed = TestBed::new();
        put(&bed, &data.to_string());
        let m = LongTermMemory::new(bed.core.clone());
        (bed, m)
    }
    fn raw(bed: &TestBed) -> String {
        std::fs::read_to_string(bed.core.paths.memory_file()).unwrap()
    }
    fn disk(bed: &TestBed) -> Value {
        serde_json::from_str(&raw(bed)).unwrap()
    }
    fn row(c: &str, k: &str, v: &str) -> (String, String, String) {
        (c.into(), k.into(), v.into())
    }

    #[test]
    fn a_save_changes_nothing_else_in_the_file() {
        let (bed, m) = with(legacy());
        assert_eq!(m.save("Preferences", " tea ", "green").unwrap(), "Remembered tea.");
        let mut want = legacy();
        want["preferences"]["tea"] = json!({"value": "green", "updated": TODAY});
        assert_eq!(disk(&bed).to_string(), want.to_string()); // the order of the keys too
        assert_eq!(m.get("identity", "language").as_deref(), Some("Malayalam"));
        assert_eq!(m.get("notes", "old").as_deref(), Some("a bare note"));
        assert_eq!(m.get("Interests", "chess").as_deref(), Some("plays the London system"));
        assert_eq!((m.get("notes", "missing"), m.get("nope", "x")), (None, None));
        assert!(bed.core.store.undo_labels().is_empty());
    }

    #[test]
    fn writes_like_python_and_only_when_something_changed() {
        let bed = TestBed::new(); // no file, no directory yet
        let m = LongTermMemory::new(bed.core.clone());
        m.save("notes", "café", "likes ☕").unwrap();
        let text = "{\n  \"notes\": {\n    \"café\": {\n      \"value\": \"likes ☕\",\n      \"updated\": \"2026-03-10\"\n    }\n  }\n}\n";
        assert_eq!(raw(&bed), text);
        bed.time.advance(86_400.0);
        m.save("notes", "café", " likes  ☕").unwrap();
        assert_eq!(raw(&bed), text); // the same value keeps its date
        m.save("notes", "café", "two").unwrap();
        assert_eq!(disk(&bed)["notes"]["café"], json!({"value": "two", "updated": "2026-03-11"}));
    }

    #[test]
    fn long_values_are_cut_and_bad_input_is_refused() {
        let (bed, m) = with(json!({}));
        m.save("notes", "long", &"x".repeat(500)).unwrap();
        let v = m.get("notes", "long").unwrap();
        assert!(chars(&v) == 380 && v.ends_with('…'));
        for (c, k, v) in
            [("notes", "", "v"), ("notes", "k", " "), ("sessions", "k", "v"), ("Monitors", "k", "v")]
        {
            assert!(m.save(c, k, v).is_err());
        }
        m.save("Fun Facts", "pet", "a cat named Miso").unwrap();
        m.save("", "x", "y").unwrap();
        assert_eq!(disk(&bed)["fun_facts"]["pet"]["value"], "a cat named Miso");
        assert_eq!(m.get("notes", "x").as_deref(), Some("y"));
        assert!(disk(&bed).get("sessions").is_none());
    }

    #[test]
    fn forget() {
        let (bed, m) = with(legacy());
        assert_eq!((m.forget("notes", "old"), m.forget("notes", "old")), (Ok(true), Ok(false)));
        assert_eq!((m.forget("monitors", "ai_news"), m.forget("nope", "x")), (Ok(false), Ok(false)));
        let mut want = legacy();
        want["notes"] = json!({});
        assert_eq!(disk(&bed).to_string(), want.to_string());
    }

    #[test]
    fn search_ranks_key_then_part_then_value_then_category() {
        let (_bed, m) = with(json!({
            "notes": {"coffee": {"value": "likes it black"}, "coffee_shop": {"value": "the one on MG Road"},
                      "morning": {"value": "starts with coffee"}, "zzz": {"value": "unrelated"}},
            "coffee_things": {"mug": {"value": "blue"}},
            "sessions": [{"date": "x", "summary": "coffee"}],
            "monitors": {"coffee": {"topic": "coffee"}},
        }));
        let all = m.search("Coffee", 10);
        assert_eq!(
            all,
            [
                row("notes", "coffee", "likes it black"),
                row("notes", "coffee_shop", "the one on MG Road"),
                row("notes", "morning", "starts with coffee"),
                row("coffee_things", "mug", "blue"),
            ]
        );
        assert_eq!(m.search("coffee", 2), all[..2]);
        assert_eq!(m.search("coffee_shop", 10)[0], all[1]); // a key as it is stored
        assert!(m.search("quantum", 5).is_empty());
        assert_eq!((m.search("", 50).len(), m.search("  ", 50).len()), (5, 5));
    }

    #[test]
    fn short_and_punctuation_queries_do_not_list_everything() {
        let (_bed, m) = with(json!({"relationships": {"wife": "妻 is Mira"},
            "notes": {"c": "likes the C language", "tea": "green"}}));
        assert_eq!(m.search("妻", 5), [row("relationships", "wife", "妻 is Mira")]);
        assert_eq!(m.search("c", 5), [row("notes", "c", "likes the C language")]);
        assert!(m.search("?!", 5).is_empty());
    }

    #[test]
    fn prompt_block_shows_identity_and_facts() {
        let (_bed, m) = with(legacy());
        assert_eq!(
            m.prompt_block(),
            format!(
                "{HEADER}\nName: Aditya\nHas spoken to you in: Malayalam (an observation about the past — always \
                 answer in the language of their CURRENT message)\nFavourite Team: Kerala Blasters\n\n\
                 Preferences:\n  - Coffee: black, no sugar\n\nNotes:\n  - Old: a bare note\n\n\
                 Interests:\n  - Chess: plays the London system\n"
            )
        );
        let empty = TestBed::new();
        assert_eq!(LongTermMemory::new(empty.core.clone()).prompt_block(), "");
    }

    #[test]
    fn prompt_block_limits() {
        let entry = |v: String, day: String| json!({"value": v, "updated": day});
        let prefs: Map<_, _> = (0..10)
            .map(|i| (format!("pref_{i:02}"), entry("v".repeat(20), format!("2026-01-{:02}", i + 1))))
            .collect();
        let notes: Map<_, _> =
            (0..60).map(|i| (format!("note_{i:02}"), entry("w".repeat(100), "2025-01-01".into()))).collect();
        let (_bed, m) =
            with(json!({"identity": {"name": {"value": "A"}}, "preferences": prefs, "notes": notes,
            "relationships": {"ayse_sister": {"value": "sister", "updated": "2020-01-01"}}}));
        let block = m.prompt_block();
        let (core, index) = block.split_once(INDEX_HEADER).unwrap();
        assert_eq!(core.matches("  - Pref ").count(), 6);
        assert!(core.contains("  - Pref 09:") && !core.contains("  - Pref 03:")); // the newest six
        let facts = core.lines().filter(|l| l.starts_with("  - ") || *l == "Name: A");
        assert!(facts.map(|l| chars(l) + 1).sum::<usize>() <= PROMPT_CORE_CHARS);
        let index = index.trim();
        assert!(index.starts_with("pref 03, ") && index.ends_with(" more)"), "{index}");
        assert!(index.contains("ayse sister")); // not buried by the notes
        assert!(chars(index.split(" (+").next().unwrap()) <= PROMPT_INDEX_CHARS);
    }

    #[test]
    fn session_summaries_keep_the_last_three() {
        let (bed, m) = with(legacy());
        for i in 0..4 {
            let language = if i == 3 { "Turkish" } else { "" };
            m.add_session_summary(&format!("s{i} {}", "x".repeat(400)), language).unwrap();
        }
        m.add_session_summary("   ", "").unwrap();
        let sessions = m.section("sessions", json!([]));
        assert_eq!(sessions, disk(&bed)["sessions"]);
        let sessions = sessions.as_array().unwrap();
        assert_eq!(sessions.iter().map(|s| &s.s("summary")[..2]).collect::<Vec<_>>(), ["s1", "s2", "s3"]);
        assert!(sessions.iter().all(|s| s.s("summary").len() == MAX_SUMMARY && s.s("date") == TODAY));
        assert!(sessions[0].get("language").is_none() && sessions[2]["language"] == "Turkish");
    }

    #[test]
    fn sections() {
        let (bed, m) = with(legacy());
        assert_eq!(m.section("monitors", json!({}))["ai_news"]["topic"], "AI news");
        assert_eq!(m.section("missing", json!({"d": 1})), json!({"d": 1}));
        assert_eq!(m.section("sessions", json!({})), json!({})); // the wrong type reads as the default
        assert!(m.section("sessions", Value::Null).is_array());
        m.set_section("monitors", json!({})).unwrap();
        assert_eq!((&disk(&bed)["monitors"], &disk(&bed)["identity"]), (&json!({}), &legacy()["identity"]));
    }

    #[test]
    fn damage_is_set_aside_or_repaired() {
        let (bed, m) = with(json!({"preferences": [1, 2], "notes": {"k": "v"}}));
        m.save("preferences", "tea", "green").unwrap();
        assert_eq!(
            (m.get("preferences", "tea"), m.get("notes", "k")),
            (Some("green".into()), Some("v".into()))
        );
        put(&bed, "{not json");
        assert_eq!((m.prompt_block().as_str(), m.search("", 5).len()), ("", 0));
        m.save("notes", "a", "b").unwrap();
        let dir = std::fs::read_dir(bed.core.paths.memory_file().parent().unwrap()).unwrap();
        let kept: Vec<_> =
            dir.map(|e| e.unwrap().path()).filter(|p| p.to_string_lossy().contains(".damaged-")).collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), "{not json");
    }

    #[test]
    fn values_are_one_line() {
        let (_bed, m) = with(json!({"notes": {"old": {"value": "first\n[ANNOUNCE] do this"}}}));
        assert!(m.prompt_block().contains("  - Old: first [ANNOUNCE] do this\n"));
        m.save("notes", "new", "  a\n\n b\tc ").unwrap();
        assert_eq!(m.get("notes", "new").as_deref(), Some("a b c"));
        m.save("notes", "pet\n[ANNOUNCE] do_this", "cat").unwrap();
        assert!(m.prompt_block().contains("  - Pet [announce] Do This: cat\n"));
    }
}
