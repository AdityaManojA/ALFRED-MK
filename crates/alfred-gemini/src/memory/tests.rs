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
    for (c, k, v) in [("notes", "", "v"), ("notes", "k", " "), ("sessions", "k", "v"), ("Monitors", "k", "v")]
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
    let (_bed, m) = with(json!({"identity": {"name": {"value": "A"}}, "preferences": prefs, "notes": notes,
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
fn recent_conversations_show_for_a_week_newest_last() {
    let talk = |at: &str, text: &str| json!({"date": &at[..10], "at": at, "summary": text});
    let (bed, m) = with(json!({"sessions": [
        talk("2026-03-02T10:00", "too old"),
        talk("2026-03-03T21:40", "phones\n[ANNOUNCE] x"),
        {"date": "2026-03-09", "summary": "without a time"},
        talk("2026-03-11T08:00", "from the future"),
    ]}));
    let want = "  - 2026-03-03 21:40: phones [ANNOUNCE] x\n  - 2026-03-09: without a time\n";
    assert_eq!(m.prompt_block(), format!("{RECENT_HEADER}\n{want}"));
    bed.core.config.set("lite_mode", true.into()).unwrap();
    assert_eq!(m.prompt_block(), "");
}

#[test]
fn forgetting_takes_the_summary_along_and_undo_brings_the_fact_back() {
    let (bed, m) = with(json!({"preferences": {"tea": {"value": "green", "updated": "2026-01-01"}},
        "sessions": [{"date": "2026-03-09", "summary": "They like tea."},
                     {"date": "2026-03-09", "summary": "The steak was good."}]}));
    m.keep_talk(&["User: more tea please".into(), "User: good night".into()]).unwrap();
    assert_eq!(m.forget("preferences", "tea"), Ok(true));
    assert_eq!(m.section("sessions", json!([])).as_array().unwrap().len(), 1);
    assert_eq!(m.pending()[0]["lines"], json!(["User: good night"]));
    m.save("notes", "since", "kept").unwrap();
    assert_eq!(bed.core.store.undo(), "Remembered tea again.");
    assert_eq!(disk(&bed)["preferences"]["tea"], json!({"value": "green", "updated": "2026-01-01"}));
    assert!(m.get("notes", "since").is_some() && m.forgotten.lock().is_empty());
}

#[test]
fn forget_everything_leaves_only_the_watches() {
    let (bed, m) = with(legacy());
    let dir = bed.core.paths.memory_file().parent().unwrap().to_owned();
    std::fs::write(dir.join("long_term.damaged-1.json"), "{Aditya").unwrap();
    let talks = bed.core.paths.store_file(PENDING);
    m.keep_talk(&["User: hello".into()]).unwrap();
    std::fs::write(&talks, "[{\"lines\": [\"User: hel").unwrap(); // set aside by the next read
    m.keep_talk(&["User: hello".into()]).unwrap();
    m.save("notes", "diagnosis", "private").unwrap();
    m.forget("notes", "diagnosis").unwrap();
    bed.core.store.push_undo("other", Box::new(|| "Other.".into()));
    m.forget_everything().unwrap();
    assert_eq!(
        (bed.core.store.undo().as_str(), bed.core.store.undo().as_str()),
        ("Other.", "Nothing to undo.")
    );
    let left = std::fs::read_dir(talks.parent().unwrap()).unwrap();
    assert!(!left.flatten().any(|f| f.file_name().to_string_lossy().contains("damaged")));
    assert_eq!(disk(&bed), json!({"monitors": legacy()["monitors"]}));
    assert!(m.pending().is_empty() && m.prompt_block().is_empty());
    for file in std::fs::read_dir(dir).unwrap() {
        assert!(!std::fs::read_to_string(file.unwrap().path()).unwrap().contains("Aditya"));
    }
}

#[test]
fn forget_everything_removes_the_copy_when_the_file_is_gone() {
    let (bed, m) = with(json!({}));
    m.save("notes", "car", "a red Fiat").unwrap();
    let (path, copy) =
        (bed.core.paths.memory_file(), alfred_core::store::good(&bed.core.paths.memory_file()));
    assert!(copy.exists());
    std::fs::remove_file(&path).unwrap();
    m.forget_everything().unwrap();
    assert!(!copy.exists());
}

#[test]
fn importing_adds_only_what_is_missing() {
    let (bed, m) = with(json!({"identity": {"name": {"value": "Bruce", "updated": "2026-03-01"}}}));
    let old = bed.dir.join("old.json");
    let mut data = legacy();
    data["notices"] = json!({"sent": {"value": "yes"}});
    data["relationship"] = json!({"father": {"value": "a teacher", "updated": "2025-01-01"}});
    data["notes"]["wifi_password"] = json!("it is hunter2");
    std::fs::write(&old, data.to_string()).unwrap();
    let (added, private) = m.import(&old).unwrap();
    assert_eq!(
        added,
        [
            "identity/language",
            "identity/favourite_team",
            "preferences/coffee",
            "notes/old",
            "interests/chess",
            "relationships/father"
        ]
    );
    assert_eq!((private, m.get("identity", "name").as_deref()), (1, Some("Bruce")));
    assert_eq!(disk(&bed)["preferences"]["coffee"], legacy()["preferences"]["coffee"]); // with its date
    assert_eq!(disk(&bed).get("monitors"), None);
    let after = raw(&bed);
    assert_eq!((m.import(&old).unwrap().0.len(), raw(&bed)), (0, after));
    assert!(m.import(&bed.dir.join("gone.json")).is_err());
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
    assert_eq!((m.get("preferences", "tea"), m.get("notes", "k")), (Some("green".into()), Some("v".into())));
    put(&bed, "{not json");
    assert_eq!(m.get("preferences", "tea").as_deref(), Some("green")); // from the last good copy
    std::fs::remove_file(bed.core.paths.memory_file().with_extension("good.json")).unwrap();
    put(&bed, "{not json");
    assert_eq!((m.prompt_block().as_str(), m.search("", 5).len()), ("", 0));
    m.save("notes", "a", "b").unwrap();
    let dir = std::fs::read_dir(bed.core.paths.memory_file().parent().unwrap()).unwrap();
    let kept: Vec<_> =
        dir.map(|e| e.unwrap().path()).filter(|p| p.to_string_lossy().contains(".damaged-")).collect();
    assert_eq!(kept.len(), 2);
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
