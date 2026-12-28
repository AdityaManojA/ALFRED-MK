//! clipboard_manager, clipboard_history: one file, newest first, numbered from 1 everywhere.
use alfred_core::store::JsonExt;
use alfred_core::text::head;
use alfred_core::tool::{boolean, integer, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, json};
use md5::{Digest, Md5};
use regex::Regex;

const MAX_ITEMS: usize = 50;
const PASSWORD_APPS: &[&str] = &[
    "1password",
    "bitwarden",
    "keepass",
    "lastpass",
    "dashlane",
    "nordpass",
    "authenticator",
    "keychain",
    "roboform",
    "enpass",
];
const SECRETS: &str = r"\bgh[po]_[A-Za-z0-9_]{36}|\bsk-[A-Za-z0-9_-]{20,}|\bAIza[A-Za-z0-9_-]{20,}|\bxox[baprs]-[A-Za-z0-9_-]{10,}|-----BEGIN (?:[A-Z]+ )?PRIVATE KEY-----";
const CODE: &[&str] = &["def ", "class ", "import ", "function ", "const ", "let ", "var ", "SELECT "];
const SECRET_NOTE: &str = "That looks like a password or key, so I did not keep it in the history.";
const EMPTY: &str = "The clipboard history is empty.";

fn matches(pattern: &str, text: &str) -> bool {
    // A pattern that does not compile must not let a secret through.
    Regex::new(pattern).map_or(true, |re| re.is_match(text))
}

/// Key-shaped text, a stored secret, or anything copied in a password manager.
fn is_sensitive(text: &str, ctx: &ToolCtx) -> bool {
    let (app, title) = ctx.platform.frontmost();
    let source = format!("{app} {title}").to_lowercase();
    text.trim().is_empty()
        || matches(SECRETS, text)
        || PASSWORD_APPS.iter().any(|a| source.contains(a))
        || ctx.core.config.secret_values().iter().any(|v| v.chars().count() >= 8 && text.contains(v.as_str()))
}

fn kind(text: &str) -> &'static str {
    let s = text.trim();
    if matches(r"^https?://\S+$", s) {
        "url"
    } else if matches(r"^[\w.-]+@[\w.-]+\.\w+$", s) {
        "email"
    } else if CODE.iter().any(|mark| s.contains(mark)) {
        "code"
    } else {
        "text"
    }
}

/// Stored items, newest first. Entries that are not items are skipped.
fn history(ctx: &ToolCtx) -> Res<Vec<Value>> {
    let mut data = ctx.core.store.load_file(&ctx.core.paths.clipboard_file(), json!([]))?;
    let mut items = std::mem::take(data.arr());
    items.retain(|i| i["text"].is_string());
    Ok(items)
}

/// Puts text at the top of the history. False when it is a secret and was not kept.
fn remember(text: &str, ctx: &ToolCtx) -> Res<bool> {
    if is_sensitive(text, ctx) {
        return Ok(false);
    }
    let now = ctx.core.clock.now();
    let hash: String = Md5::digest(text.as_bytes()).iter().take(3).map(|b| format!("{b:02x}")).collect();
    let words: Vec<&str> = text.split_whitespace().collect();
    let item = json!({
        "id": format!("clip_{}_{hash}", now.format("%Y%m%d_%H%M%S")),
        "text": text,
        "preview": words.join(" ").chars().take(80).collect::<String>(),
        "type": kind(text),
        "timestamp": now.format("%Y-%m-%dT%H:%M:%S").to_string(),
        "char_count": text.chars().count(),
        "word_count": words.len(),
        "source_app": ctx.platform.frontmost().0,
    });
    ctx.core.store.change_file(&ctx.core.paths.clipboard_file(), json!([]), 2, "", |data| {
        let items = data.arr();
        items.retain(|i| i.is_object() && i["text"] != text);
        for i in items.iter_mut() {
            i.obj().shift_remove("embedding"); // legacy 384-float vectors; nothing reads them
        }
        items.insert(0, item);
        items.truncate(MAX_ITEMS);
    })?;
    Ok(true)
}

/// History after taking in whatever is on the clipboard now (there is no listener).
fn sync(ctx: &ToolCtx) -> Res<Vec<Value>> {
    let items = history(ctx)?;
    let current = match ctx.platform.clipboard_get() {
        // "empty" would hide why, such as a missing program
        Err(e) if items.is_empty() && ctx.platform.name() == "linux" => return Err(e),
        read => read.unwrap_or_default(),
    };
    let newest = items.first().is_some_and(|i| i.s("text") == current);
    if !current.trim().is_empty() && !newest && remember(&current, ctx)? {
        return history(ctx);
    }
    Ok(items)
}

fn listing<'a>(numbered: impl Iterator<Item = (usize, &'a Value)>) -> String {
    numbered
        .map(|(n, i)| {
            let preview = i.s("preview");
            let shown = if preview.is_empty() { head(i.s("text"), 80) } else { preview };
            format!("{n}. {shown}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The text argument exactly as sent: what is copied must not be trimmed.
fn exact_text(args: &Args) -> String {
    match args.raw("text") {
        Some(Value::String(s)) => s.clone(),
        _ => args.str("text"),
    }
}

fn manager(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let numbered = |items: &[Value], count: usize| {
        listing(items.iter().take(count).enumerate().map(|(n, i)| (n + 1, i)))
    };
    Ok(match args.str("action").to_lowercase().as_str() {
        "copy" | "add" => {
            let text = exact_text(args);
            if text.trim().is_empty() {
                return Ok("What should I copy?".into());
            }
            ctx.platform.clipboard_set(&text)?;
            if remember(&text, ctx)? { "Copied.".into() } else { format!("Copied. {SECRET_NOTE}") }
        }
        "recent" | "get_recent" | "list" => {
            let count = args.int("count", 3)?.clamp(1, MAX_ITEMS as i64) as usize;
            let out = numbered(&sync(ctx)?, count);
            if out.is_empty() { EMPTY.into() } else { out }
        }
        "search" | "find" => {
            let mut query = args.str("query").to_lowercase();
            if query.is_empty() {
                query = args.str("text").to_lowercase();
            }
            if query.is_empty() {
                return Ok("What should I look for?".into());
            }
            let items = history(ctx)?;
            let hits = items
                .iter()
                .enumerate()
                .filter(|(_, i)| i.s("text").to_lowercase().contains(&query))
                .take(5)
                .map(|(n, i)| (n + 1, i));
            let out = listing(hits);
            if out.is_empty() { format!("Nothing in the clipboard history matches {query}.") } else { out }
        }
        "paste" | "select" | "restore" => {
            let items = history(ctx)?;
            let target = ["index", "id"]
                .iter()
                .map(|k| args.str(k))
                .find(|v| !v.is_empty())
                .unwrap_or_else(|| "1".into());
            let n = if target.bytes().all(|b| b.is_ascii_digit()) {
                target.parse().unwrap_or(0)
            } else {
                items.iter().position(|i| i.s("id") == target).map_or(0, |k| k + 1)
            };
            let Some(item) = n.checked_sub(1).and_then(|k: usize| items.get(k)) else {
                return Ok(format!(
                    "There is no clipboard item {target}. The history has {} items.",
                    items.len()
                ));
            };
            let paste = args.bool("auto_paste", false);
            if paste {
                ctx.may_act()?;
            }
            ctx.platform.clipboard_set(item.s("text"))?;
            if paste {
                ctx.platform.paste_text(item.s("text"))?;
                format!("Pasted item {n}.")
            } else {
                format!("Item {n} is on the clipboard.")
            }
        }
        _ => "Unknown action. Use one of: recent, search, paste, copy.".into(),
    })
}

fn view(args: &Args, ctx: &ToolCtx) -> Res<String> {
    Ok(match args.str("action").to_lowercase().as_str() {
        "clear" | "wipe" | "reset" => {
            ctx.core.store.change_file(
                &ctx.core.paths.clipboard_file(),
                json!([]),
                2,
                "clear the clipboard history",
                |d| d.arr().clear(),
            )?;
            "The clipboard history is empty now.".into()
        }
        "push" => {
            let text = exact_text(args);
            if text.trim().is_empty() {
                "What should I add to the history?".into()
            } else if remember(&text, ctx)? {
                "Added to the clipboard history.".into()
            } else {
                SECRET_NOTE.into()
            }
        }
        "show" | "list" | "history" => {
            let items = sync(ctx)?;
            let out = listing(items.iter().take(10).enumerate().map(|(n, i)| (n + 1, i)));
            if out.is_empty() { EMPTY.into() } else { out }
        }
        "latest" | "last" | "current" => match sync(ctx)?.first() {
            Some(i) => {
                let text: String = i.s("text").chars().take(500).collect();
                format!("The newest clipboard item is: {text}")
            }
            None => EMPTY.into(),
        },
        _ => "Unknown action. Use one of: show, clear, latest, push.".into(),
    })
}

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "clipboard_manager",
            "Clipboard history kept between sessions. recent lists the newest items, search finds \
             text in older ones, paste puts an item back on the clipboard (item 1 is always the \
             newest), copy puts new text on the clipboard.",
            manager,
        )
        .param("action", string("recent | search | paste | copy"))
        .param("count", integer("How many recent items to list (default 3)"))
        .param("query", string("Text to look for in the history"))
        .param("index", string("Item number as listed (1 = newest) or an item id"))
        .param("text", string("Text for the copy action"))
        .param("auto_paste", boolean("Also paste the item into the focused app (default false)"))
        .required(&["action"]),
    );
    reg.add(
        Tool::new(
            "clipboard_history",
            "Simple view of the clipboard history. show lists the last items, latest reads the \
             newest one, clear empties the history, push adds text to it.",
            view,
        )
        .param("action", string("show | clear | latest | push"))
        .param("text", string("Text to add to the history (push only)"))
        .required(&["action"]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::AlfredError;
    use alfred_core::testkit::TestBed;

    fn stored(bed: &TestBed) -> Vec<Value> {
        history(&bed.ctx()).unwrap()
    }
    fn manager(bed: &TestBed, args: Value) -> String {
        bed.call("clipboard_manager", args)
    }
    fn simple(bed: &TestBed, args: Value) -> String {
        bed.call("clipboard_history", args)
    }
    fn clip(bed: &TestBed) -> String {
        bed.platform.clipboard.lock().clone()
    }

    #[test]
    fn copy_list_search_and_paste_share_one_numbering() {
        let bed = TestBed::with(register);
        for text in ["alpha", "beta", "gamma"] {
            assert_eq!(manager(&bed, json!({"action": "copy", "text": text})), "Copied.");
        }
        assert_eq!(manager(&bed, json!({"action": "recent"})), "1. gamma\n2. beta\n3. alpha");
        assert_eq!(manager(&bed, json!({"action": "recent", "count": 1})), "1. gamma");
        assert_eq!(simple(&bed, json!({"action": "show"})), "1. gamma\n2. beta\n3. alpha");
        assert_eq!(manager(&bed, json!({"action": "search", "query": "BET"})), "2. beta");
        assert_eq!(manager(&bed, json!({"action": "paste", "index": "2"})), "Item 2 is on the clipboard.");
        assert_eq!(clip(&bed), "beta");
        assert_eq!(
            manager(&bed, json!({"action": "paste", "index": 3, "auto_paste": true})),
            "Pasted item 3."
        );
        assert_eq!(bed.platform.called().pop().unwrap(), "paste_text alpha");
        bed.core.config.set("look_only", true.into()).unwrap();
        let before = bed.platform.called().len();
        let said = manager(&bed, json!({"action": "paste", "index": 3, "auto_paste": true}));
        assert!(said.contains("Look only is on") && bed.platform.called().len() == before);
        bed.core.config.set("look_only", false.into()).unwrap();
        let item = stored(&bed)[0].clone();
        assert_eq!(
            manager(&bed, json!({"action": "paste", "index": item["id"]})),
            "Item 1 is on the clipboard."
        );
        assert!(
            manager(&bed, json!({"action": "paste", "index": "9"}))
                .starts_with("There is no clipboard item 9.")
        );
        assert!(
            manager(&bed, json!({"action": "paste", "index": "0"}))
                .starts_with("There is no clipboard item 0.")
        );
        let keys: Vec<&str> = item.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            ["id", "text", "preview", "type", "timestamp", "char_count", "word_count", "source_app"]
        );
        assert_eq!((item.s("source_app"), item.s("type")), ("Finder", "text"));
    }

    #[test]
    fn a_listing_takes_in_the_current_clipboard_once() {
        let bed = TestBed::with(register);
        *bed.platform.clipboard.lock() = "https://example.com/a?b=Xy12&c=9".into();
        assert_eq!(
            simple(&bed, json!({"action": "latest"})),
            "The newest clipboard item is: https://example.com/a?b=Xy12&c=9"
        );
        manager(&bed, json!({"action": "recent"}));
        assert_eq!(stored(&bed).len(), 1);
        assert_eq!(stored(&bed)[0].s("type"), "url");
        assert_eq!((kind("a.b@c.de"), kind("def f():")), ("email", "code"));
    }

    #[test]
    fn secrets_are_never_stored() {
        let bed = TestBed::with(register);
        let secrets = [
            format!("ghp_{}", "a1B2".repeat(9)),
            format!("sk-{}", "x".repeat(32)),
            format!("token AIzaSy{}", "k".repeat(33)),
            "xoxb-1234567890-abc".into(),
            "-----BEGIN RSA PRIVATE KEY-----\nabc".into(),
            "-----BEGIN PRIVATE KEY-----".into(),
        ];
        for secret in &secrets {
            *bed.platform.clipboard.lock() = secret.clone();
            assert_eq!(simple(&bed, json!({"action": "show"})), EMPTY);
            assert_eq!(simple(&bed, json!({"action": "push", "text": secret})), SECRET_NOTE);
            assert!(manager(&bed, json!({"action": "copy", "text": secret})).contains("did not keep"));
            assert_eq!(&clip(&bed), secret);
        }
        bed.core.config.set("gmail_app_password", "hunter2hunter2".into()).unwrap();
        assert_eq!(simple(&bed, json!({"action": "push", "text": "login hunter2hunter2 ok"})), SECRET_NOTE);
        bed.platform.switch_to("1Password 7", "Vault");
        assert_eq!(simple(&bed, json!({"action": "push", "text": "plain words"})), SECRET_NOTE);
        assert!(!bed.core.paths.clipboard_file().exists());
    }

    #[test]
    fn a_legacy_file_loads_and_is_cleaned_and_capped() {
        let bed = TestBed::with(register);
        let legacy = json!([{"id": "clip_a", "text": "old one", "preview": "old one", "embedding": [0.1]},
                            "junk", {"id": "x", "text": "older", "embedding": null}]);
        let path = bed.core.paths.clipboard_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, legacy.to_string()).unwrap();
        assert_eq!(manager(&bed, json!({"action": "recent"})), "1. old one\n2. older");
        simple(&bed, json!({"action": "push", "text": "new"}));
        assert!(stored(&bed).iter().all(|i| i.get("embedding").is_none()));
        for n in 0..55 {
            simple(&bed, json!({"action": "push", "text": format!("item {n}")}));
        }
        simple(&bed, json!({"action": "push", "text": "item 30"}));
        let texts: Vec<String> = stored(&bed).iter().map(|i| i.s("text").to_owned()).collect();
        assert_eq!(
            (texts.len(), &texts[..2], texts[49].as_str()),
            (50, &["item 30".to_owned(), "item 54".to_owned()][..], "item 5")
        );
    }

    #[test]
    fn prompts_clear_undo_and_an_unreachable_clipboard() {
        let bed = TestBed::with(register);
        simple(&bed, json!({"action": "push", "text": "keep me"}));
        assert_eq!(
            manager(&bed, json!({"action": "search", "query": "zzz"})),
            "Nothing in the clipboard history matches zzz."
        );
        assert_eq!(manager(&bed, json!({"action": "search"})), "What should I look for?");
        assert_eq!(manager(&bed, json!({"action": "copy"})), "What should I copy?");
        assert!(manager(&bed, json!({"action": "explode"})).starts_with("Unknown action."));
        assert!(simple(&bed, json!({"action": "explode"})).starts_with("Unknown action."));
        assert_eq!(simple(&bed, json!({"action": "clear"})), "The clipboard history is empty now.");
        assert!(stored(&bed).is_empty());
        assert_eq!(bed.core.store.undo(), "Undone: clear the clipboard history");
        assert_eq!(stored(&bed)[0].s("text"), "keep me");
        *bed.platform.fail.lock() = Some(AlfredError::user("I need wl-clipboard for that."));
        assert_eq!(manager(&bed, json!({"action": "paste"})), "I need wl-clipboard for that.");
        assert_eq!(manager(&bed, json!({"action": "copy", "text": "y"})), "I need wl-clipboard for that.");
    }
}
