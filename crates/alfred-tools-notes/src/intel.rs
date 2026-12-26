//! intel_notes: a store tool with undo and a confirmed destructive action.
//! config/intel_notes.json is [{"title", "content", "type", "time", "date"}].
use alfred_core::store::JsonExt;
use alfred_core::text::{head, title_case};
use alfred_core::tool::{plain, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, json};

const MAX_NOTES: usize = 200;

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "intel_notes",
            "Saves a note, link, code snippet or reference data to the user's notes when they ask to \
             note or keep something, and lists or clears those notes.",
            intel_notes,
        )
        .param("action", string("add | list | clear. Default add."))
        .param("title", string("Short title for the entry."))
        .param("content", string("The note text, link, code or data. With list or clear: 'all'."))
        .param("note_type", string("note | link | data | code. Detected from the content if left out."))
        .required(&["content"]),
    );
}

fn note_type(content: &str, explicit: &str) -> &'static str {
    let explicit = explicit.to_lowercase();
    if let Some(t) = ["note", "link", "data", "code"].into_iter().find(|t| *t == explicit) {
        return t;
    }
    let c = content.trim();
    let is_link = ["http://", "https://"]
        .iter()
        .any(|scheme| c.split(scheme).skip(1).any(|rest| rest.starts_with(|x: char| !x.is_whitespace())));
    if is_link {
        "link"
    } else if c.starts_with("```") || c.starts_with(['{', '[']) || c.contains("\n    ") {
        if c.contains("```") { "code" } else { "data" }
    } else if c.contains(':') && c.lines().count() > 2 {
        "data"
    } else {
        "note"
    }
}

fn intel_notes(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = args.choice("action", &["add", "list", "clear"], "add")?;
    let (store, path) = (ctx.core.store.clone(), ctx.core.paths.intel_notes_file());
    if action != "add" {
        let mut data = store.load_file(&path, json!([]))?;
        let notes = data.arr();
        if action == "list" {
            notes.retain(Value::is_object);
        }
        if notes.is_empty() {
            return Ok("There are no notes.".into());
        }
        if action == "clear" {
            let detail = format!("{} saved notes will be removed.", notes.len());
            return Ok(ctx.confirm("clear_notes", "Clear all notes", &detail, move || {
                store.change_file(&path, json!([]), 2, "clear all notes", |d| d.arr().clear())?;
                Ok("All notes cleared.".into())
            }));
        }
        let last = &notes[notes.len().saturating_sub(10)..];
        let field = |n: &Value, key, missing: &str| n.get(key).map_or_else(|| missing.to_owned(), plain);
        let title = |n: &Value| field(n, "title", "Untitled");
        let body: Vec<String> =
            last.iter().map(|n| format!("{}\n{}", title(n), field(n, "content", ""))).collect();
        ctx.show("Notes", &body.join("\n\n"));
        let names: Vec<String> = last
            .iter()
            .map(|n| format!("{} ({}, {})", title(n), field(n, "type", "note"), field(n, "date", "")))
            .collect();
        return Ok(format!("{} notes, newest last:\n{}", notes.len(), names.join("\n")));
    }
    let (content, mut title) = (args.str("content"), args.str("title"));
    if title.is_empty() {
        let first = content.lines().next().unwrap_or("");
        title = head(first, 40).to_owned();
        if title.len() < first.len() {
            title += "...";
        }
    }
    let (kind, now) = (note_type(&content, &args.str("note_type")), ctx.core.clock.now());
    let entry = json!({"title": title, "content": content, "type": kind,
                       "time": now.format("%H:%M:%S").to_string(), "date": now.format("%Y-%m-%d").to_string()});
    store.change_file(&path, json!([]), 2, &format!("note '{title}'"), |d| {
        let notes = d.arr();
        notes.push(entry);
        let extra = notes.len().saturating_sub(MAX_NOTES);
        notes.drain(..extra);
    })?;
    ctx.show(&title, &content);
    Ok(format!("{} saved: '{title}'.", title_case(kind)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::EventKind;
    use alfred_core::testkit::{TestBed, assert_matches_legacy};

    #[test]
    fn schema() {
        assert_matches_legacy(&TestBed::with(register).registry, &["intel_notes"]);
    }

    #[test]
    fn adds_lists_and_undoes() {
        let bed = TestBed::with(register);
        assert_eq!(
            bed.call("intel_notes", json!({"content": "https://example.org"})),
            "Link saved: 'https://example.org'."
        );
        assert_eq!(
            bed.call("intel_notes", json!({"action": "list", "content": "all"})),
            "1 notes, newest last:\nhttps://example.org (link, 2026-03-10)"
        );
        assert_eq!(bed.seen(EventKind::ShowContent).len(), 2);
        assert_eq!(bed.core.store.undo(), "Undone: note 'https://example.org'");
        assert_eq!(
            bed.call("intel_notes", json!({"action": "list", "content": "all"})),
            "There are no notes."
        );
    }

    #[test]
    fn clearing_waits_for_yes() {
        let bed = TestBed::with(register);
        bed.call("intel_notes", json!({"content": "buy milk"}));
        let path = bed.core.paths.intel_notes_file();
        assert!(
            bed.call("intel_notes", json!({"action": "clear", "content": "all"}))
                .starts_with("[CONFIRMATION_PENDING]")
        );
        assert_eq!(bed.answer(false), "Cancelled: Clear all notes.");
        assert_eq!(bed.core.store.load_file(&path, json!([])).unwrap().arr().len(), 1);
        bed.call("intel_notes", json!({"action": "clear", "content": "all"}));
        assert_eq!(bed.answer(true), "All notes cleared.");
        assert_eq!(bed.core.store.load_file(&path, json!([])).unwrap(), json!([]));
    }

    #[test]
    fn types_titles_and_the_cap() {
        assert_eq!(note_type("```py\nx = 1\n```", ""), "code");
        assert_eq!(note_type("{\"a\": 1}", ""), "data");
        assert_eq!(note_type("name: a\nage: 2\ncity: c", ""), "data");
        assert_eq!(note_type("steps\n    one", ""), "data");
        assert_eq!(note_type("the http:// prefix", ""), "note");
        assert_eq!(note_type("https://x.test", "NOTE"), "note");
        let bed = TestBed::with(register);
        let long = "A very long first line that keeps going well past forty characters\nsecond";
        assert_eq!(
            bed.call("intel_notes", json!({"content": long})),
            "Note saved: 'A very long first line that keeps going ...'."
        );
        let path = bed.core.paths.intel_notes_file();
        let old: Vec<Value> = (0..200).map(|i| json!({"title": i.to_string(), "extra": 1})).collect();
        bed.core.store.change_file(&path, json!([]), 2, "", |d| *d = json!(old)).unwrap();
        bed.call("intel_notes", json!({"content": "newest"}));
        let saved = bed.core.store.load_file(&path, json!([])).unwrap();
        assert_eq!(saved.as_array().unwrap().len(), 200);
        assert_eq!(saved[0], json!({"title": "1", "extra": 1}));
        assert_eq!(
            (saved[199]["content"].as_str(), saved[199]["date"].as_str()),
            (Some("newest"), Some("2026-03-10"))
        );
    }

    #[test]
    fn bad_input() {
        let bed = TestBed::with(register);
        assert_eq!(bed.call("intel_notes", json!({"action": "add"})), "Missing: content.");
        assert!(
            bed.call("intel_notes", json!({"action": "shred", "content": "x"})).contains("Unknown action")
        );
        assert!(!bed.core.paths.intel_notes_file().exists());
    }
}
