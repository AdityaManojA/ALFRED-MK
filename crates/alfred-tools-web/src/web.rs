//! web_search and news_brief.
use alfred_core::services::NewsItem;
use alfred_core::tool::{integer, string, strings};
use alfred_core::{AlfredError, Args, Registry, Res, Tool, ToolCtx, bail};

use crate::news;

/// The text cut at a sentence end: the full answer is on screen.
pub(crate) fn spoken(text: &str, limit: usize) -> String {
    let Some((end, _)) = text.char_indices().nth(limit) else { return text.to_owned() };
    let cut = &text[..end];
    match cut.rfind(". ").max(cut.rfind('\n')) {
        Some(at) if at > cut.len() / 2 => cut[..=at].trim().to_owned(),
        _ => cut.trim().to_owned(),
    }
}

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "web_search",
            "Searches the web. Use for current facts, events, prices or anything you are unsure of, instead \
             of guessing; not for settled facts you know. Modes: search (default), news (headlines and \
             the day they were published, no details), research (a thorough answer), price (what something \
             costs), compare (items side by side).",
            web_search,
        )
        .param("query", string("Search query or topic."))
        .param("mode", string("Leave out for a normal search, and always for when, where, who or why something happened. news = only a list of headlines | research | price | compare. If one mode did not answer, change the mode, not the words"))
        .param("items", strings("Items to compare (compare mode)."))
        .param("aspect", string("What to compare: price | specs | reviews | features"))
        .required(&["query"])
        .non_blocking(),
    );
    reg.add(
        Tool::new(
            "news_brief",
            "Current news headlines, optionally on one topic: 'what's in the news', 'latest \
             headlines on AI', 'any news about India'.",
            news_brief,
        )
        .param(
            "topic",
            string("Optional topic such as 'technology', 'India', 'sports'. Leave out for world headlines."),
        )
        .param("count", integer("How many headlines, 1 to 10. Default 5."))
        .once_per_request(),
    );
}

fn web_search(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let query = args.str("query");
    let items = args.list("items");
    let mode = if items.is_empty() { args.str_or("mode", "search").to_lowercase() } else { "compare".into() };
    let asked = if mode == "compare" {
        let aspect = Some(args.str("aspect")).filter(|a| !a.is_empty());
        let aspect = aspect.unwrap_or_else(|| "features, price and reviews".into());
        let what = if items.is_empty() { query.clone() } else { items.join(", ") };
        format!("{what} in terms of {aspect}")
    } else {
        query.clone()
    };
    let search = ctx.services.search.need()?;
    // headlines cannot answer these, and the model asks for news all the same
    let words: Vec<&str> = query.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let asks = |(i, w): (usize, &&str)| match w.to_lowercase().as_str() {
        "when" | "where" | "why" => true,
        "who" => *w == "who" || i == 0 && *w == "Who", // not the WHO, nor Doctor Who
        "date" => i == 0 || !words[i - 1].eq_ignore_ascii_case("to"), // not "up to date"
        _ => false,
    };
    let news = mode == "news" && !words.iter().enumerate().any(asks);
    let research = mode == "research";
    let mode = match mode.as_str() {
        "news" if news => "news",
        known @ ("research" | "price" | "compare") => known,
        _ => "search",
    };
    // not declared: only a sub-agent of delegate_task asks for it, the voice would read addresses out
    let helper = args.bool("pages", false);
    let (text, pages) =
        if helper { search.found(&asked, mode)? } else { (search.web(&asked, mode)?, vec![]) };
    if text.is_empty() {
        if let Some(why) = search.down() {
            bail!("{why}");
        }
        if let Some(why) = ctx.services.llm.get().and_then(|llm| llm.trouble()) {
            bail!("I could not search the web for {query}. {why}");
        }
        let nothing = format!("I found nothing on the web for {query}.");
        return if helper { Err(AlfredError::user(nothing)) } else { Ok(nothing) }; // for it a step that failed
    }
    ctx.show(&format!("Search: {query}"), &text);
    let sources: String = pages.iter().map(|(title, url)| format!("\n- {title}: {url}")).collect();
    let sources = if sources.is_empty() { sources } else { format!("\nPages it came from:{sources}") };
    // a sub-agent's search is only a step of its task, no finished research
    let kept = if research && !helper { ctx.keep_research(&query, &text, true) } else { "" };
    Ok(spoken(&text, 1200) + &sources + kept)
}

fn news_brief(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let topic = args.str("topic");
    let count = args.int("count", 5)?.clamp(1, 10) as usize;
    let mut items = ctx.services.search.need()?.news(&topic, count)?;
    items.truncate(count);
    if items.is_empty() {
        return Ok("I could not get any headlines right now.".into());
    }
    let head = if topic.is_empty() { "Headlines".into() } else { format!("Headlines on {topic}") };
    let shown: Vec<String> = items
        .iter()
        .map(|i| {
            [&i.title, &i.snippet, &i.url]
                .into_iter()
                .filter(|s| !s.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect();
    ctx.show(&head, &shown.join("\n\n"));
    let said: Vec<String> = items
        .iter()
        .zip(1..)
        .map(|(i, n)| {
            let i = NewsItem { title: i.title.trim_end_matches('.').into(), ..i.clone() };
            format!("{n}. {}.", news::line(&i))
        })
        .collect();
    Ok(format!("{head}: {}", said.join(" ")))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use alfred_core::bus::{Event, EventKind};
    use alfred_core::json;
    use alfred_core::services::{NewsItem, Search};
    use alfred_core::testkit::TestBed;
    use parking_lot::Mutex;
    use std::sync::Arc;

    #[derive(Default)]
    pub(crate) struct FakeSearch {
        pub asked: Mutex<Vec<(String, String)>>,
        pub answer: Mutex<String>,
        pub headlines: Mutex<usize>,
        pub down: Mutex<Option<String>>,
    }
    impl Search for FakeSearch {
        fn web(&self, query: &str, mode: &str) -> Res<String> {
            self.asked.lock().push((query.into(), mode.into()));
            Ok(self.answer.lock().clone())
        }
        fn found(&self, query: &str, mode: &str) -> Res<(String, Vec<(String, String)>)> {
            Ok((self.web(query, mode)?, vec![("Paris".into(), "https://a.test/Paris".into())]))
        }
        fn down(&self) -> Option<String> {
            self.down.lock().clone()
        }
        fn news(&self, query: &str, max: usize) -> Res<Vec<NewsItem>> {
            self.asked.lock().push((query.into(), format!("news:{max}")));
            Ok((1..=*self.headlines.lock())
                .take(max)
                .map(|n| NewsItem {
                    title: format!("Headline {n}."),
                    url: format!("https://n.example/{n}"),
                    source: "Wire".into(),
                    snippet: "More.".into(),
                    date: "2026-12-26T08:00:00+00:00".into(),
                })
                .collect())
        }
    }

    fn bed() -> (TestBed, Arc<FakeSearch>) {
        let bed = TestBed::with(register);
        let search = Arc::new(FakeSearch::default());
        *search.answer.lock() = "Paris is the capital of France.".into();
        *search.headlines.lock() = 10;
        bed.services.search.set(search.clone());
        (bed, search)
    }

    fn shown(bed: &TestBed) -> Vec<(String, String)> {
        bed.seen(EventKind::ShowContent)
            .into_iter()
            .filter_map(|e| match e {
                Event::ShowContent { title, text } => Some((title, text)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn answers_and_mirrors_on_screen() {
        let (bed, search) = bed();
        let said = bed.call("web_search", json!({"query": "capital of France"}));
        assert_eq!(said, "Paris is the capital of France.");
        assert_eq!(*search.asked.lock(), [("capital of France".into(), "search".into())]);
        assert_eq!(shown(&bed), [("Search: capital of France".into(), said)]);
        let said = bed.call("web_search", json!({"query": "capital of France", "pages": true}));
        assert!(said.ends_with("France.\nPages it came from:\n- Paris: https://a.test/Paris"), "{said}");
    }

    #[test]
    fn research_is_kept_in_the_notes_and_nothing_else_is() {
        let (bed, _) = bed();
        let notes = bed.core.paths.user_home().join("Documents/Vault");
        std::fs::create_dir_all(&notes).unwrap();
        bed.core.config.set("notes_folder", notes.to_string_lossy().into()).unwrap();
        let research = |mode: &str| bed.call("web_search", json!({"query": "fusion", "mode": mode}));
        assert_eq!(research("research"), "Paris is the capital of France.", "no research area yet");
        let folder = bed.core.guard.create_area(alfred_core::guard::Area::Research).unwrap();
        bed.core.config.set("notes_research", folder.to_string_lossy().into()).unwrap();
        research("search");
        bed.call("web_search", json!({"query": "fusion", "mode": "research", "pages": true}));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        assert!(research("research").ends_with("It is saved in your research folder."));
        assert!(folder.join("2026-03-10 fusion.md").is_file());
        let undone = bed.core.store.undo();
        assert!(undone.starts_with("Moved the saved research to the "), "{undone}"); // Trash or Recycle Bin
    }

    #[test]
    fn modes_map_onto_search_and_news() {
        let (bed, search) = bed();
        bed.call("web_search", json!({"query": "tariffs", "mode": "news"}));
        bed.call("web_search", json!({"query": "fusion", "mode": "research"}));
        bed.call("web_search", json!({"query": "a Leica Q3", "mode": "price"}));
        bed.call(
            "web_search",
            json!({"query": "phones", "items": ["Pixel 9", "iPhone 16"], "aspect": "price"}),
        );
        bed.call("web_search", json!({"query": "x", "mode": "nonsense"}));
        let asked = search.asked.lock();
        assert_eq!(asked[0], ("tariffs".into(), "news".into()));
        assert_eq!(asked[1], ("fusion".into(), "research".into()));
        assert_eq!(asked[2], ("a Leica Q3".into(), "price".into()));
        assert_eq!(asked[3], ("Pixel 9, iPhone 16 in terms of price".into(), "compare".into()));
        assert_eq!(asked[4], ("x".into(), "search".into()));
        drop(asked);
        for (query, mode) in [
            ("When did the bridge fall", "search"),
            ("bridge collapse, when?", "search"),
            ("bridge collapse date?", "search"),
            ("when's the election", "search"),
            ("Who won the election", "search"),
            ("WHO report", "news"),
            ("Doctor Who news", "news"),
            ("up to date news on Ukraine", "news"),
        ] {
            bed.call("web_search", json!({"query": query, "mode": "news"}));
            assert_eq!(search.asked.lock().last().unwrap().1, mode, "{query}");
        }
    }

    #[test]
    fn long_answers_are_cut_for_speech_but_shown_whole() {
        let (bed, search) = bed();
        let long = "A sentence that is fairly long é. ".repeat(100);
        *search.answer.lock() = long.clone();
        let said = bed.call("web_search", json!({"query": "long"}));
        assert!(said.chars().count() <= 1200 && said.ends_with('.'));
        assert_eq!(shown(&bed)[0].1, long);
    }

    #[test]
    fn failures_are_sentences() {
        let (bed, search) = bed();
        search.answer.lock().clear();
        *search.headlines.lock() = 0;
        assert_eq!(bed.call("web_search", json!({"query": "zzz"})), "I found nothing on the web for zzz.");
        assert!(!bed.run("web_search", json!({"query": "zzz"})).failed);
        assert!(bed.run("web_search", json!({"query": "zzz", "pages": true})).failed, "a step of a helper");
        *search.down.lock() = Some("Web search does not work right now.".into());
        assert_eq!(bed.call("web_search", json!({"query": "zzz"})), "Web search does not work right now.");
        assert!(shown(&bed).is_empty());
        assert_eq!(bed.call("web_search", json!({})), "Missing: query.");
        assert_eq!(bed.call("news_brief", json!({})), "I could not get any headlines right now.");
        let none = TestBed::with(register);
        for (tool, args) in [("web_search", json!({"query": "x"})), ("news_brief", json!({}))] {
            assert_eq!(none.call(tool, args), "Search is not available right now.");
        }
    }

    #[test]
    fn news_brief_honours_count_and_topic() {
        let (bed, search) = bed();
        let said = bed.call("news_brief", json!({"topic": "AI", "count": 2}));
        assert_eq!(
            said,
            "Headlines on AI: 1. Headline 1 (Wire, published 26 Dec 2026). 2. Headline 2 (Wire, published 26 \
             Dec 2026)."
        );
        assert!(shown(&bed)[0].1.contains("https://n.example/2"));
        let said = bed.call("news_brief", json!({"count": 99}));
        assert!(said.starts_with("Headlines: 1.") && said.contains("10. Headline 10"));
        assert_eq!(search.asked.lock()[1], (String::new(), "news:10".into()));
    }
}
