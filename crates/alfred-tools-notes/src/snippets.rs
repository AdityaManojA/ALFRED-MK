//! snippets: {title: text}.
use alfred_core::store::JsonExt;
use alfred_core::tool::{boolean, plain, string};
use alfred_core::{AlfredError, Args, Registry, Res, Tool, ToolCtx, json};

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "snippets",
            "Saves texts the user needs often and puts them on the clipboard: 'save my address \
             as...', 'copy my address', 'save what I copied as invoice footer'. Not for \
             passwords. Older clipboard contents are clipboard_manager.",
            snippets,
        )
        .param("action", string("save | copy | list | remove"))
        .param("title", string("Its short name, e.g. 'address'."))
        .param("text", string("save: the exact text."))
        .param("from_clipboard", boolean("save: take the text from the clipboard instead."))
        .required(&["action"]),
    );
}

fn unreachable_clipboard<E>(_: E) -> AlfredError {
    AlfredError::user("I could not reach the clipboard.")
}

fn snippets(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = args.choice("action", &["save", "copy", "list", "remove"], "list")?;
    let title = args.str("title").replace('_', " ").trim().to_lowercase();
    let store = &ctx.core.store;
    let mut data = store.load("snippets", json!({}))?;
    let data = data.obj();
    let names = data.keys().cloned().collect::<Vec<_>>().join(", ");
    if action == "list" {
        return Ok(if data.is_empty() {
            "No saved texts yet.".into()
        } else {
            format!("Saved texts: {names}.")
        });
    }
    if title.is_empty() {
        return Ok("Which text?".into());
    }
    if action == "save" {
        let text = if args.bool("from_clipboard", false) {
            ctx.platform.clipboard_get().map_err(unreachable_clipboard)?
        } else {
            // Saved exactly as given, so not through args.str(), which trims.
            args.raw("text").map_or_else(String::new, |v| v.as_str().map_or_else(|| plain(v), str::to_owned))
        };
        if text.trim().is_empty() {
            return Ok("What is the text?".into());
        }
        let label = format!("text '{title}'");
        store.change("snippets", json!({}), &label, |d| {
            d.obj().insert(title.clone(), text.into());
        })?;
        let verb = if data.contains_key(&title) { "Replaced" } else { "Saved" };
        return Ok(format!("{verb} '{title}'."));
    }
    let hits: Vec<&String> = if data.contains_key(&title) {
        data.keys().filter(|t| **t == title).collect()
    } else {
        data.keys().filter(|t| t.contains(&title)).collect()
    };
    let [hit] = hits[..] else {
        let names = if names.is_empty() { "none" } else { &names };
        return Ok(format!("No single match for '{title}'. Saved texts: {names}."));
    };
    if action == "copy" {
        // A hand-edited file may hold a number: copy it as text, not as an empty clipboard.
        let text =
            data.get(hit).map(|v| v.as_str().map_or_else(|| plain(v), str::to_owned)).unwrap_or_default();
        ctx.platform.clipboard_set(&text).map_err(unreachable_clipboard)?;
        return Ok(format!("'{hit}' is on the clipboard, ready to paste."));
    }
    if *hit != title {
        return Ok(format!("Did you mean '{hit}'? Say its full name to remove it."));
    }
    store.change("snippets", json!({}), &format!("remove text '{title}'"), |d| {
        d.obj().shift_remove(&title);
    })?;
    Ok(format!("Removed '{title}'."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::Value;
    use alfred_core::testkit::TestBed;

    fn load(bed: &TestBed) -> Value {
        bed.core.store.load("snippets", json!({})).unwrap()
    }

    fn seed(bed: &TestBed, v: Value) {
        bed.core.store.change("snippets", json!({}), "", |d| *d = v).unwrap();
    }

    #[test]
    fn save_copy_list_remove_and_undo() {
        let bed = TestBed::with(register);
        let call = |a| bed.call("snippets", a);
        seed(&bed, json!({"invoice footer": "Pay within 14 days.\nThank you."}));
        assert_eq!(
            call(json!({"action": "save", "title": "Home_Address", "text": "12 Lake Road"})),
            "Saved 'home address'."
        );
        *bed.platform.clipboard.lock() = "IBAN 123".into();
        assert_eq!(call(json!({"action": "save", "title": "bank", "from_clipboard": true})), "Saved 'bank'.");
        assert_eq!(call(json!({"action": "save", "title": "bank", "text": "IBAN 456"})), "Replaced 'bank'.");
        assert_eq!(bed.core.store.undo(), "Undone: text 'bank'");
        assert_eq!(
            load(&bed),
            json!({"invoice footer": "Pay within 14 days.\nThank you.",
                   "home address": "12 Lake Road", "bank": "IBAN 123"})
        );
        assert_eq!(call(json!({"action": "list"})), "Saved texts: invoice footer, home address, bank.");
        assert_eq!(
            call(json!({"action": "copy", "title": "address"})),
            "'home address' is on the clipboard, ready to paste."
        );
        assert_eq!(*bed.platform.clipboard.lock(), "12 Lake Road");
        assert_eq!(
            call(json!({"action": "remove", "title": "address"})),
            "Did you mean 'home address'? Say its full name to remove it."
        );
        assert_eq!(call(json!({"action": "remove", "title": "home address"})), "Removed 'home address'.");
        assert!(load(&bed).get("home address").is_none());
        bed.core.store.undo();
        assert_eq!(load(&bed)["home address"], "12 Lake Road");
    }

    #[test]
    fn a_stored_number_is_copied_as_text() {
        let bed = TestBed::with(register);
        seed(&bed, json!({"pin": 42}));
        bed.call("snippets", json!({"action": "copy", "title": "pin"}));
        assert_eq!(*bed.platform.clipboard.lock(), "42");
    }

    #[test]
    fn bad_input_and_clipboard_failure() {
        let bed = TestBed::with(register);
        let call = |a| bed.call("snippets", a);
        assert_eq!(call(json!({"action": "list"})), "No saved texts yet.");
        assert_eq!(call(json!({"action": "copy"})), "Which text?");
        assert_eq!(call(json!({"action": "save", "title": "a"})), "What is the text?");
        seed(&bed, json!({"home address": "x", "work address": "y"}));
        assert_eq!(
            call(json!({"action": "copy", "title": "address"})),
            "No single match for 'address'. Saved texts: home address, work address."
        );
        *bed.platform.fail.lock() = Some(AlfredError::user("no clipboard"));
        assert_eq!(
            call(json!({"action": "copy", "title": "home address"})),
            "I could not reach the clipboard."
        );
        // The fake clipboard cannot fail on reading, only on writing.
    }
}
