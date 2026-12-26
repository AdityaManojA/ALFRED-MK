//! lists: {name: [{"text", "done"}]}.
use alfred_core::store::JsonExt;
use alfred_core::text::title_case;
use alfred_core::tool::{plain, string, strings};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, bail, json};

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "lists",
            "Keeps the user's lists: to-do, shopping, packing or any named list. Use for \
             'add milk to my shopping list', 'what's on my to-do list', 'I finished the \
             report'. For something with a time use schedule_task.",
            lists,
        )
        .param("action", string("add | show | done | remove | clear_done"))
        .param("list_name", string("Which list, e.g. 'shopping'. Default 'to-do'."))
        .param("items", strings("Items to add, tick off or remove."))
        .required(&["action"])
        .repeat(5),
    );
}

/// The entry meant by `wanted`: the exact text, else the only one containing it.
/// `open_only` leaves out ticked entries.
fn find(entries: &[Value], wanted: &str, open_only: bool) -> Option<usize> {
    let wanted = wanted.to_lowercase();
    let pool: Vec<(usize, String)> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| !(open_only && e.b("done")))
        .map(|(i, e)| (i, e.s("text").to_lowercase()))
        .collect();
    if let Some((i, _)) = pool.iter().find(|(_, t)| *t == wanted) {
        return Some(*i);
    }
    let mut hits = pool.iter().filter(|(_, t)| t.contains(&wanted));
    match (hits.next(), hits.next()) {
        (Some((i, _)), None) => Some(*i),
        _ => None,
    }
}

fn lists(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = args.choice("action", &["add", "show", "done", "remove", "clear_done"], "show")?;
    let lowered = args.str_or("list_name", "to-do").to_lowercase();
    let name = match lowered.strip_suffix(" list").unwrap_or(&lowered).trim() {
        "" | "todo" | "to do" | "tasks" => "to-do",
        other => other,
    };
    let items: Vec<String> = match args.raw("items") {
        Some(Value::Array(a)) => a.iter().map(plain).collect(),
        Some(v) => vec![plain(v)],
        None => vec![],
    };
    let items: Vec<String> = items.into_iter().filter(|i| !i.is_empty()).collect();
    let store = &ctx.core.store;

    if action == "show" {
        let data = store.load("lists", json!({}))?;
        let entries = data[name].as_array().filter(|e| !e.is_empty());
        let Some(entries) = entries else {
            let others: Vec<&str> = data
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, e)| e.as_array().is_some_and(|e| !e.is_empty()))
                .map(|(n, _)| n.as_str())
                .collect();
            let tail = if others.is_empty() {
                String::new()
            } else {
                format!(" Lists with something on them: {}.", others.join(", "))
            };
            return Ok(format!("The {name} list is empty.{tail}"));
        };
        let rows: Vec<String> = entries
            .iter()
            .map(|e| format!("{}{}", if e.b("done") { "[done] " } else { "" }, e.s("text")))
            .collect();
        let text = rows.join("\n");
        ctx.show(&title_case(&format!("{name} list")), &text);
        return Ok(format!("{name} list:\n{text}"));
    }
    if action == "clear_done" {
        let label = format!("clear done items from {name}");
        let n = store.change("lists", json!({}), &label, |data| {
            data.get_mut(name).and_then(Value::as_array_mut).map_or(0, |entries| {
                let before = entries.len();
                entries.retain(|e| !e.b("done"));
                before - entries.len()
            })
        })?;
        return Ok(format!("Removed {n} finished items from the {name} list."));
    }
    if items.is_empty() {
        return Ok("Which item?".into());
    }

    let label = format!("{action} on the {name} list");
    let (hit, missed, left) = store.change("lists", json!({}), &label, |data| {
        let data = data.obj();
        let fresh = !data.contains_key(name);
        let Some(entries) = data.entry(name).or_insert_with(|| json!([])).as_array_mut() else {
            bail!("I could not read the {name} list.");
        };
        let (mut hit, mut missed) = (vec![], vec![]);
        for text in &items {
            if action == "add" {
                let lower = text.to_lowercase();
                if !entries.iter().any(|e| e.s("text").to_lowercase() == lower && !e.b("done")) {
                    entries.push(json!({"text": text, "done": false}));
                }
                hit.push(text.clone());
                continue;
            }
            let Some(i) = find(entries, text, action == "done") else {
                missed.push(text.as_str());
                continue;
            };
            hit.push(entries[i].s("text").to_owned());
            if action == "done" {
                entries[i]["done"] = true.into();
            } else {
                entries.remove(i);
            }
        }
        let left = entries.iter().filter(|e| !e.b("done")).count();
        if fresh && entries.is_empty() {
            data.shift_remove(name); // a miss on an unknown list must not create it
        }
        Ok((hit, missed.join(", "), left))
    })??;
    let verb = match action.as_str() {
        "add" => "Added",
        "done" => "Ticked off",
        _ => "Removed",
    };
    let mut out = String::new();
    if !hit.is_empty() {
        out = format!("{verb}: {}. ", hit.join(", "));
    }
    if !missed.is_empty() {
        out += &format!("No single match on the {name} list for: {missed}. Which one? ");
    }
    Ok(format!("{out}{left} open on the {name} list."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::Event;
    use alfred_core::EventKind;
    use alfred_core::testkit::TestBed;

    fn load(bed: &TestBed) -> Value {
        bed.core.store.load("lists", json!({})).unwrap()
    }

    #[test]
    fn every_action_and_undo() {
        let bed = TestBed::with(register);
        let call = |a: Value| bed.call("lists", a);
        assert_eq!(call(json!({"action": "show"})), "The to-do list is empty.");
        assert_eq!(
            call(json!({"action": "add", "list_name": "Shopping List",
                        "items": ["Milk", "Oat milk", "Bread", "milk"]})),
            "Added: Milk, Oat milk, Bread, milk. 3 open on the shopping list."
        );
        assert_eq!(
            call(json!({"action": "add", "list_name": "todo", "items": "Call the bank"})),
            "Added: Call the bank. 1 open on the to-do list."
        );
        assert_eq!(
            call(json!({"action": "done", "list_name": "shopping", "items": ["bread"]})),
            "Ticked off: Bread. 2 open on the shopping list."
        );
        assert_eq!(
            call(json!({"action": "show", "list_name": "shopping"})),
            "shopping list:\nMilk\nOat milk\n[done] Bread"
        );
        assert_eq!(
            bed.seen(EventKind::ShowContent).last(),
            Some(&Event::ShowContent {
                title: "Shopping list".into(),
                text: "Milk\nOat milk\n[done] Bread".into()
            })
        );
        assert_eq!(
            call(json!({"action": "clear_done", "list_name": "shopping"})),
            "Removed 1 finished items from the shopping list."
        );
        assert_eq!(
            call(json!({"action": "remove", "list_name": "shopping", "items": ["oat"]})),
            "Removed: Oat milk. 1 open on the shopping list."
        );
        assert_eq!(bed.core.store.undo(), "Undone: remove on the shopping list");
        assert_eq!(
            load(&bed),
            json!({"shopping": [{"text": "Milk", "done": false}, {"text": "Oat milk", "done": false}],
                   "to-do": [{"text": "Call the bank", "done": false}]})
        );
        for alias in ["tasks", "to do", "To-Do list"] {
            assert_eq!(call(json!({"action": "show", "list_name": alias})), "to-do list:\nCall the bank");
        }
        assert_eq!(
            call(json!({"action": "show", "list_name": "packing"})),
            "The packing list is empty. Lists with something on them: shopping, to-do."
        );
    }

    #[test]
    fn ambiguous_item_asks_and_changes_nothing() {
        let bed = TestBed::with(register);
        let old = json!({"shopping": [{"text": "Milk", "done": false, "shop": "x"},
                                      {"text": "Oat milk", "done": false},
                                      {"text": "Eggs", "done": true}], "empty": []});
        bed.core.store.change("lists", json!({}), "", |d| *d = old.clone()).unwrap();
        let call = |a: Value| bed.call("lists", a);
        assert_eq!(
            call(json!({"action": "done", "list_name": "shopping", "items": ["mil"]})),
            "No single match on the shopping list for: mil. Which one? 2 open on the shopping list."
        );
        assert!(
            call(json!({"action": "remove", "list_name": "nowhere", "items": ["x"]}))
                .contains("No single match")
        );
        assert_eq!(load(&bed), old);
        assert!(bed.core.store.undo_labels().is_empty());
        assert_eq!(
            call(json!({"action": "done", "list_name": "shopping", "items": ["milk"]})),
            "Ticked off: Milk. 1 open on the shopping list."
        );
        let data = load(&bed);
        assert_eq!(data["shopping"][0], json!({"text": "Milk", "done": true, "shop": "x"}));
        assert_eq!((&data["shopping"][1], &data["empty"]), (&old["shopping"][1], &json!([])));
    }

    #[test]
    fn bad_input() {
        let bed = TestBed::with(register);
        assert_eq!(bed.call("lists", json!({"action": "add"})), "Which item?");
        assert!(bed.call("lists", json!({"action": "sort"})).contains("Unknown action"));
        assert_eq!(load(&bed), json!({}));
    }
}
