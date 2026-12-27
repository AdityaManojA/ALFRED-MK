//! Memory and session tools.
use alfred_core::bus::Level;
use alfred_core::services::{Ask, Memory, Prompt};
use alfred_core::text::{elide, head, squeeze};
use alfred_core::tool::{Scheduling, Then, boolean, string, strings};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, ToolResult, bail};

use crate::memory::words;

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "save_memory",
            "Saves a lasting personal fact about the user: name, city, job, preferences, people, projects, \
             plans. Call it silently when the user reveals one; never announce it. Not for weather, reminders, \
             searches, one-off commands or dates (important_dates). Values in English.",
            save_memory,
        )
        .param("category", string("identity | preferences | projects | relationships | wishes | notes"))
        .param("key", string("Short snake_case name, e.g. favorite_food."))
        .param("value", string("The fact, in English."))
        .required(&["category", "key", "value"]),
    );
    reg.add(
        Tool::new(
            "recall_memory",
            "Looks up stored facts about the user that your memory block does not show, such as the names under \
             [ALSO REMEMBERED]. Call it before saying you do not know something personal; an empty query lists \
             everything. action='forget' deletes one fact or promise: 'forget that I like tea', 'that is no \
             longer true'. Never for a bare 'forget it' or 'never mind'. A fact that changed goes to save_memory.",
            recall_memory,
        )
        .param("query", string("A keyword or two. Empty lists everything. forget: the words of that one fact."))
        .param("action", string("recall | forget. Default recall.")),
    );
    reg.add(
        Tool::new(
            "update_daily_briefing",
            "Saves what the user wants in the daily briefing: topics, news categories, or the city for its \
             weather. If they only say 'update my briefing' with no details, ask what to change first, then \
             call this.",
            update_daily_briefing,
        )
        .param(
            "preferences",
            string("What the briefing should focus on, in English, e.g. 'tech news, AI and cricket'."),
        )
        .param("city", string("City for the briefing's weather, if the user named one."))
        .param("topics", strings("Specific topics, if listed."))
        .required(&["preferences"])
        .scheduling(Scheduling::WhenIdle)
        .declare_behavior(),
    );
    reg.add(
        Tool::new(
            "go_to_sleep",
            "Puts the assistant into standby: 'go to sleep', 'sleep', 'take a nap', 'stand down', 'stop \
             listening', 'sleep mode'. It stops listening until the wake word. This does not quit the \
             application. Not for 'wait' or 'hang on', in any language.",
            |_, _| Ok(then("Going to sleep. The wake word wakes me.", Then::Sleep)),
        )
        .once_per_request(),
    );
    reg.add(
        Tool::new(
            "shutdown_alfred",
            "Quits the assistant application. Only on a direct, explicit order to shut down, quit or exit the \
             assistant. Never on a casual goodbye, background speech, a film or song lyrics, and never for a \
             request to sleep (go_to_sleep). Needs confirmation=true.",
            |args, _| {
                Ok(if args.bool("confirmation", false) {
                    then("Shutting down.", Then::Shutdown)
                } else {
                    "Shutdown ignored: it needs an explicit order to quit.".into()
                })
            },
        )
        .param("confirmation", boolean("True only when the user explicitly ordered the shutdown."))
        .required(&["confirmation"])
        .once_per_request(),
    );
    reg.add(
        Tool::new(
            "clear_chat",
            "Clears the conversation and the chat log and starts a fresh session: 'clear the chat', 'wipe the \
             history', 'start over'.",
            |_, _| Ok(then("Chat cleared.", Then::ClearChat)),
        )
        .once_per_request(),
    );
    reg.add(
        Tool::new(
            "undo",
            "Reverses the last change you made: a list, note, budget or other saved entry, a file you moved or \
             wrote, a setting you changed. Use on 'undo', 'revert', 'take it back', 'put it back', 'cancel \
             that'. action='list' says what can be undone. Not the undo key of the app on screen.",
            undo,
        )
        .param("action", string("undo | list. Default undo.")),
    );
    reg.add(
        Tool::new(
            "queue_background_task",
            "Hands a slow thinking or research job to a background worker while the conversation goes on: 'look \
             into X and tell me when you are done', a long comparison, a draft, a summary. The answer is \
             announced when ready. Not for anything another tool does.",
            queue_background_task,
        )
        .param("task_type", string("What kind of job, e.g. research, summary, draft, comparison."))
        .param("payload", string("The full task in English, with every detail the worker needs."))
        .required(&["task_type"]),
    );
}

fn then(text: &str, then: Then) -> ToolResult {
    ToolResult { text: text.into(), then, ..ToolResult::default() }
}

fn save_memory(args: &Args, ctx: &ToolCtx) -> Res<ToolResult> {
    let memory = ctx.services.memory.need()?;
    let text = memory.save(&args.str("category"), &args.str("key"), &args.str("value"))?;
    Ok(ToolResult { text, silent: true, ..ToolResult::default() })
}

fn recall_memory(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let query = args.str("query");
    let memory = ctx.services.memory.need()?;
    if args.choice("action", &["recall", "forget"], "recall")? == "forget" {
        return forget_memory(&query, &*memory);
    }
    let rows = memory.search(&query, 1000);
    let all = query.is_empty();
    if rows.is_empty() {
        return Ok(if all {
            "Nothing is stored yet.".into()
        } else {
            format!("Nothing is stored about '{query}'.")
        });
    }
    let mut lines =
        vec![if all { "Stored facts:".into() } else { format!("Stored facts matching '{query}':") }];
    let show = if all { 30 } else { 8 }; // "everything" still has to fit one reply
    lines.extend(
        rows.iter().take(show).map(|(cat, key, value)| format!("{cat}/{}: {value}", key.replace('_', " "))),
    );
    if rows.len() > show {
        lines.push(format!("(+{} more; search with a narrower keyword)", rows.len() - show));
    }
    Ok(lines.join("\n"))
}

type Row = (String, String, String);
/// "last media type (interests): a song"
fn label((category, key, value): &Row) -> String {
    format!("{} ({}): {}", key.replace('_', " "), category.replace('_', " "), elide(value, 60))
}

/// Rows named by the query (the key, with or without its category, or a whole label), else rows whose key
/// and value hold every word of it: search() takes any one word or part of one, too loose for deleting.
fn matching(rows: Vec<Row>, query: &str) -> Vec<Row> {
    let query = words(query);
    if query.trim().is_empty() {
        return vec![];
    }
    let named = |r: &&Row| {
        let (category, key) = (&r.0, &r.1);
        [key.clone(), format!("{category} {key}"), format!("{key} {category}"), label(r)]
            .iter()
            .any(|name| words(name) == query)
    };
    let exact: Vec<_> = rows.iter().filter(named).cloned().collect();
    if !exact.is_empty() {
        return exact;
    }
    let has = |r: &Row| {
        let all = words(&format!("{} {}", r.1, r.2));
        query.split_whitespace().all(|w| all.contains(&format!(" {w} ")))
    };
    rows.into_iter().filter(has).collect()
}

fn forget_memory(query: &str, memory: &dyn Memory) -> Res<String> {
    if query.is_empty() {
        bail!("Say what to forget.");
    }
    let found = matching(memory.search("", usize::MAX), query);
    let Some(first) = found.first() else { return Ok(format!("Nothing is stored about '{query}'.")) };
    // the same fact may be stored in several categories
    if found.iter().all(|r| words(&r.1) == words(&first.1) && r.2 == first.2) {
        for (category, key, _) in &found {
            memory.forget(category, key)?;
        }
        return Ok(format!("Forgotten: {}.", squeeze(&first.1.replace('_', " "))));
    }
    let names: Vec<String> = found.iter().take(8).map(label).collect();
    Ok(format!("Several facts match: {}. Ask which one.", names.join("; ")))
}

fn update_daily_briefing(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let memory = ctx.services.memory.need()?;
    let (mut focus, city, topics) = (args.str("preferences"), args.str("city"), args.list("topics"));
    if !topics.is_empty() {
        focus = format!("{focus} (Topics: {})", topics.join(", ")).trim().to_owned();
    }
    if focus.is_empty() {
        bail!("What should the briefing focus on?");
    }
    memory.save("preferences", "briefing_preference", &focus)?;
    if !city.is_empty() {
        memory.save("identity", "city", &city)?;
    }
    for stale in ["weather:", "daily_brief:", "web_news:"] {
        ctx.core.cache.invalidate(stale);
    }
    let place = if city.is_empty() { String::new() } else { format!(" Weather location: {city}.") };
    Ok(format!("Briefing focus saved: {focus}.{place}"))
}

fn undo(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let store = &ctx.core.store;
    if args.choice("action", &["undo", "list"], "undo")? == "undo" {
        return Ok(store.undo());
    }
    let mut labels = store.undo_labels();
    labels.reverse();
    Ok(if labels.is_empty() {
        "Nothing to undo.".into()
    } else {
        format!("Can be undone, newest first: {}.", labels.join("; "))
    })
}

fn queue_background_task(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let llm = ctx.services.llm.need()?;
    let (kind, payload) = (args.str("task_type"), args.str("payload"));
    let started = format!("The {kind} task is running. Its answer is announced when it is ready.");
    let later = ctx.clone();
    let work = move || {
        let cap = later.core.tunables.result_cap_chars; // the dispatcher never sees this answer
        let task = if payload.is_empty() { kind.clone() } else { format!("{kind}: {payload}") };
        let lower = kind.to_lowercase();
        let is = |of: &[&str]| lower.split(|c: char| !c.is_alphabetic()).any(|w| of.contains(&w));
        // "newsletter" is no news, and "draft a news post" is writing
        let look_up = is(&["search", "research"]) || is(&["web", "news"]) && !is(&["draft", "write"]);
        let about = if payload.is_empty() { &kind } else { &payload };
        let search = later.services.search.get().filter(|_| look_up);
        let mode = if later.private { "private" } else { "background" };
        let found = search.and_then(|s| s.web(about, mode).ok()).filter(|a| !a.trim().is_empty());
        let searched = found.is_some();
        let answer = found.or_else(|| {
            let ask = format!(
                "Do this task and answer in plain spoken sentences, at most 80 words, no markdown, no \
                 preamble.\n\nTask: {task}"
            );
            llm.text(&Ask::smart(ask).timeout(60.0))
        });
        let text = match answer.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
            Some(answer) => {
                // no undo: by now "undo that" means something the user did later
                let keep = searched && lower.contains("research");
                let kept = if keep { later.keep_research(about, answer, false) } else { "" };
                let memory =
                    if look_up && !searched { "I found nothing on the web; from memory: " } else { "" };
                format!("{kind}: {memory}{}{kept}", head(answer, cap))
            }
            None => {
                let why = llm.trouble().unwrap_or_default();
                format!("The {kind} task produced no result. {why}").trim_end().to_owned()
            }
        };
        match later.services.session.get() {
            // not ANNOUNCE, which asks for one short sentence: the answer has up to 80 words
            Some(session) => {
                session.say(Prompt::tagged("Background Task Result", text).private(later.private))
            }
            None => later.toast(&text, Level::Info),
        }
    };
    ctx.core.workers.spawn("background-task", Box::new(work));
    Ok(started)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::memory::LongTermMemory;
    use alfred_core::services::{NewsItem, Search};
    use alfred_core::store::JsonExt;
    use alfred_core::testkit::TestBed;
    use alfred_core::{Services, json};
    use parking_lot::Mutex;

    /// Every search brings `.0`; keeps what it was asked.
    #[derive(Default)]
    struct Web(Mutex<String>, Mutex<Vec<String>>);
    impl Search for Web {
        fn web(&self, query: &str, mode: &str) -> Res<String> {
            self.1.lock().push(format!("{mode}: {query}"));
            Ok(self.0.lock().clone())
        }
        fn news(&self, _: &str, _: usize) -> Res<Vec<NewsItem>> {
            Ok(vec![])
        }
    }
    fn web(bed: &TestBed) -> Arc<Web> {
        let web = Arc::new(Web::default());
        bed.services.search.set(web.clone());
        web
    }

    fn bed() -> (TestBed, Arc<LongTermMemory>) {
        let bed = TestBed::with(register);
        let memory = Arc::new(LongTermMemory::new(bed.core.clone()));
        bed.services.memory.set(memory.clone());
        (bed, memory)
    }

    #[test]
    fn save_is_silent_and_recall_finds_it() {
        let (bed, memory) = bed();
        assert_eq!(bed.call("recall_memory", json!({})), "Nothing is stored yet.");
        let fact = json!({"category": "preferences", "key": "favorite_food", "value": "masala dosa"});
        let saved = bed.run("save_memory", fact);
        assert_eq!((saved.text.as_str(), saved.silent), ("Remembered favorite food.", true));
        assert_eq!(memory.get("preferences", "favorite_food").as_deref(), Some("masala dosa"));
        let line = "preferences/favorite food: masala dosa";
        assert_eq!(
            bed.call("recall_memory", json!({"query": "food"})),
            format!("Stored facts matching 'food':\n{line}")
        );
        assert_eq!(bed.call("recall_memory", json!({})), format!("Stored facts:\n{line}"));
        assert_eq!(bed.call("recall_memory", json!({"query": "car"})), "Nothing is stored about 'car'.");
    }

    #[test]
    fn refusals_are_sentences() {
        let (bed, _) = bed();
        assert_eq!(bed.call("save_memory", json!({"category": "notes", "key": "k"})), "Missing: value.");
        let bad = json!({"category": "sessions", "key": "k", "value": "v"});
        assert_eq!(bed.call("save_memory", bad), "'sessions' is not a memory category.");
        assert!(!bed.core.paths.memory_file().exists());
        let bare = TestBed::with(register);
        let fact = json!({"category": "notes", "key": "k", "value": "v"});
        for (tool, args) in [
            ("save_memory", fact),
            ("recall_memory", json!({})),
            ("update_daily_briefing", json!({"preferences": "x"})),
        ] {
            assert_eq!(bare.call(tool, args), "Memory is not available right now.");
        }
    }

    #[test]
    fn recall_says_when_there_is_more() {
        let (bed, memory) = bed();
        for i in 0..35 {
            memory.save("notes", &format!("fact_{i:02}"), &format!("value {i}")).unwrap();
        }
        let some = bed.call("recall_memory", json!({"query": "fact"}));
        assert_eq!(some.lines().count(), 10);
        assert!(some.ends_with("\n(+27 more; search with a narrower keyword)"));
        let all = bed.call("recall_memory", json!({}));
        assert!(all.lines().count() == 32 && all.contains("\n(+5 more"));
    }

    #[test]
    fn forgetting_removes_one_fact_and_asks_when_unsure() {
        let (bed, memory) = bed();
        for (key, value) in [("tea", "green"), ("tea_shop", "the one on MG Road"), ("car", "a red Fiat")] {
            memory.save("preferences", key, value).unwrap();
        }
        memory.save("notes", "shop", "sells tea on Mondays").unwrap();
        let forget = |q: &str| bed.call("recall_memory", json!({"query": q, "action": "forget"}));
        assert_eq!(forget(""), "Say what to forget.");
        assert_eq!(forget("coffee"), "Nothing is stored about 'coffee'.");
        let both = "shop (notes): sells tea on Mondays; tea shop (preferences): the one on MG Road";
        assert_eq!(forget("shop tea"), format!("Several facts match: {both}. Ask which one."));
        assert_eq!(forget("Tea"), "Forgotten: tea."); // the exact name beats the parts
        assert_eq!(forget("red fiat"), "Forgotten: car.");
        memory.save("notes", "later", "learned since").unwrap();
        assert_eq!(bed.call("undo", json!({})), "Remembered car again.");
        assert_eq!(memory.get("preferences", "car").as_deref(), Some("a red Fiat"));
        assert!(memory.get("notes", "later").is_some() && memory.get("preferences", "tea").is_none());
        assert_eq!(memory.search("", 99).len(), 4);
    }

    #[test]
    fn forgetting_needs_whole_words_and_not_the_category() {
        let (bed, memory) = bed();
        memory.save("preferences", "favourite_team", "Kerala Blasters").unwrap();
        memory.save("preferences", "favourite_food", "steak and chips").unwrap();
        let forget = |q: &str| bed.call("recall_memory", json!({"query": q, "action": "forget"}));
        for q in ["tea", "preferences", "?"] {
            assert_eq!(forget(q), format!("Nothing is stored about '{q}'."));
        }
        assert_eq!(memory.search("", 99).len(), 2);
    }

    #[test]
    fn facts_with_the_same_name_can_be_told_apart() {
        let (bed, memory) = bed();
        for (category, key, value) in [
            ("identity", "last_media", "a film"),
            ("interests", "last_media", "a song"),
            ("notes", "last_media", "a song"),
            ("preferences", "language_ Malayalam", "speaks it"),
            ("preferences", "language_malayalam", "speaks it"),
        ] {
            memory.save(category, key, value).unwrap();
        }
        let forget = |q: &str| bed.call("recall_memory", json!({"query": q, "action": "forget"}));
        let all = "last media (identity): a film; last media (interests): a song; last media (notes): a song";
        let mut said = forget("last media");
        for one in all.split("; ") {
            assert!(said.contains(one), "{said}");
        }
        assert_eq!(forget("identity/last media"), "Forgotten: last media.");
        assert!(memory.get("identity", "last_media").is_none());
        assert_eq!(memory.search("song", 9).len(), 2);
        said = forget("last media (notes): a song");
        assert_eq!(said, "Forgotten: last media.");
        assert_eq!(memory.search("song", 9).len(), 1);
        assert_eq!(forget("language malayalam"), "Forgotten: language Malayalam.");
        assert!(memory.search("malayalam", 9).is_empty());
    }

    #[test]
    fn the_briefing_focus_is_saved_and_old_answers_go() {
        let (bed, memory) = bed();
        let cache = &bed.core.cache;
        for key in ["weather:Kochi", "daily_brief:x", "web_news:ai", "fx:AED"] {
            cache.put(key, "old".into(), 600.0);
        }
        let args = json!({"preferences": "tech news", "city": "Thrissur", "topics": ["AI", "cricket"]});
        assert_eq!(
            bed.call("update_daily_briefing", args),
            "Briefing focus saved: tech news (Topics: AI, cricket). Weather location: Thrissur."
        );
        let saved = memory.get("preferences", "briefing_preference");
        assert_eq!(saved.as_deref(), Some("tech news (Topics: AI, cricket)"));
        assert!(["weather:Kochi", "daily_brief:x", "web_news:ai"].iter().all(|k| cache.get(k).is_none()));
        assert_eq!(cache.get("fx:AED"), Some("old".into()));
        let args = json!({"preferences": "football"});
        assert_eq!(bed.call("update_daily_briefing", args), "Briefing focus saved: football.");
        assert_eq!(memory.get("identity", "city").as_deref(), Some("Thrissur")); // untouched without a city
    }

    #[test]
    fn sleep_shutdown_and_clear_chat_leave_the_action_to_the_session() {
        let (bed, _) = bed();
        assert_eq!(bed.run("go_to_sleep", json!({})).then, Then::Sleep);
        assert_eq!(bed.run("clear_chat", json!({})).then, Then::ClearChat);
        for yes in [json!(true), json!("true")] {
            assert_eq!(bed.run("shutdown_alfred", json!({"confirmation": yes})).then, Then::Shutdown);
        }
        let no = bed.run("shutdown_alfred", json!({"confirmation": false}));
        assert!(no.text.contains("ignored") && no.then == Then::Nothing);
        let missing = bed.run("shutdown_alfred", json!({}));
        assert_eq!((missing.text.as_str(), missing.then), ("Missing: confirmation.", Then::Nothing));
        assert!(bed.session.actions.lock().is_empty() && bed.session.said.lock().is_empty());
    }

    #[test]
    fn undo_lists_newest_first_and_reverses() {
        let (bed, _) = bed();
        assert_eq!(bed.call("undo", json!({})), "Nothing to undo.");
        assert_eq!(bed.call("undo", json!({"action": "list"})), "Nothing to undo.");
        let store = &bed.core.store;
        store.change("lists", json!({}), "add milk", |d| d["to-do"].arr().push("milk".into())).unwrap();
        store.change("habits", json!({}), "log a run", |d| d["run"] = json!(["2026-12-26"])).unwrap();
        let listed = "Can be undone, newest first: log a run; add milk.";
        assert_eq!(bed.call("undo", json!({"action": "list"})), listed);
        assert_eq!(bed.call("undo", json!({})), "Undone: log a run");
        assert_eq!(store.load("habits", json!({})).unwrap(), json!({}));
        assert_eq!(store.load("lists", json!({})).unwrap(), json!({"to-do": ["milk"]}));
        assert_eq!(bed.call("undo", json!({"action": "Undo"})), "Undone: add milk");
        assert!(bed.call("undo", json!({"action": "redo"})).starts_with("Unknown action"));
    }

    #[test]
    fn a_background_task_reports_through_the_session() {
        let (bed, _) = bed();
        bed.llm.reply(" Rust is faster; Go is simpler. ");
        let args = json!({"task_type": "comparison", "payload": "Rust versus Go for a CLI"});
        let started = "The comparison task is running. Its answer is announced when it is ready.";
        assert_eq!(bed.call("queue_background_task", args), started);
        let said = bed.session.said.lock()[0].clone();
        assert_eq!(said.tag, "Background Task Result"); // the tag spec/prompt.txt explains
        assert_eq!(said.text, "comparison: Rust is faster; Go is simpler.");
        assert!(bed.llm.asked.lock()[0].ends_with("Task: comparison: Rust versus Go for a CLI"));
    }

    #[test]
    fn background_research_searches_first() {
        let (bed, _) = bed();
        let web = web(&bed);
        bed.llm.reply("From the model itself.");
        let args = json!({"task_type": "web research", "payload": "latest Mars mission"});
        bed.call("queue_background_task", args);
        assert_eq!(web.1.lock()[0], "background: latest Mars mission");
        assert_eq!(bed.llm.asked.lock().len(), 1);
        *web.0.lock() = "Grounded answer.".into();
        bed.call("queue_background_task", json!({"task_type": "research"}));
        *web.0.lock() = "é".repeat(9000);
        bed.call("queue_background_task", json!({"task_type": "news"}));
        let texts = bed.session.texts();
        assert_eq!(
            texts[..2],
            [
                "web research: I found nothing on the web; from memory: From the model itself.",
                "research: Grounded answer."
            ]
        );
        assert_eq!(texts[2].chars().count(), "news: ".len() + bed.core.tunables.result_cap_chars);
        // writing is no look-up, and private words go to Gemini only
        web.1.lock().clear();
        for kind in ["newsletter draft", "news post draft"] {
            bed.call("queue_background_task", json!({"task_type": kind, "payload": "bake sale"}));
        }
        assert!(web.1.lock().is_empty());
        let private = ToolCtx { private: true, ..bed.ctx() };
        let args = json!({"task_type": "research_task", "payload": "tides"});
        bed.registry.call("queue_background_task", args, &private, 4000);
        assert_eq!(*web.1.lock(), ["private: tides"]);
    }

    #[test]
    fn background_research_is_kept_and_leaves_undo_alone() {
        let (bed, _) = bed();
        let (web, folder) = (web(&bed), bed.research_area());
        bed.llm.reply("From the model itself.");
        bed.call("queue_background_task", json!({"task_type": "research", "payload": "tides"}));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0, "what no search brought is not kept");
        *web.0.lock() = "Grounded answer.".into();
        bed.core.store.push_undo("move report", Box::new(|| "Moved back.".into()));
        bed.llm.reply("Grounded answer.");
        for kind in ["summary", "research"] {
            bed.call("queue_background_task", json!({"task_type": kind, "payload": "tides"}));
        }
        let files: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|f| f.unwrap().file_name()).collect();
        assert_eq!(files, ["2026-03-10 tides.md"]);
        let said = bed.session.texts();
        assert_eq!(said[1], "summary: Grounded answer.");
        assert!(said[2].ends_with("It is saved in your research folder."));
        assert_eq!(bed.core.store.undo(), "Moved back.");
    }

    #[test]
    fn background_failures_are_sentences() {
        let (mut bed, _) = bed();
        bed.call("queue_background_task", json!({"task_type": "summary", "payload": "x"}));
        assert_eq!(bed.session.texts(), ["The summary task produced no result."]);
        bed.services = Arc::new(Services::default());
        let args = json!({"task_type": "summary"});
        assert_eq!(bed.call("queue_background_task", args), "Gemini is not available right now.");
    }
}
