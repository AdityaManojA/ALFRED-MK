//! flashcards: {deck: [{"q", "a", "box", "due": "YYYY-MM-DD"}]}.
use alfred_core::store::JsonExt;
use alfred_core::tool::{array, boolean, plain, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, json};
use chrono::Days;

/// Days until a card returns, after that many right in a row.
const WAIT: [u64; 7] = [0, 1, 3, 7, 16, 35, 90];

pub fn register(reg: &mut Registry) {
    let card = json!({"type": "OBJECT", "properties": {"question": string(""), "answer": string("")},
                      "required": ["question", "answer"]});
    reg.add(
        Tool::new(
            "flashcards",
            "Study cards that return after a day, then three, then a week: 'make ten flashcards \
             about the French Revolution', 'quiz me'. Ask one card at a time, judge the user's \
             reply yourself, then call answer, which gives the next card.",
            flashcards,
        )
        .param("action", string("add | quiz | answer | decks | remove"))
        .param("deck", string("The subject, e.g. 'french revolution'. Always give it with add."))
        .param("cards", array(card, "add: the cards."))
        .param("question", string("answer: the question that was asked, word for word."))
        .param("correct", boolean("answer: whether the user got it right."))
        .required(&["action"]),
    );
}

fn cards(deck: &Value) -> &[Value] {
    deck.as_array().map_or(&[], Vec::as_slice)
}

fn flashcards(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = args.choice("action", &["add", "quiz", "answer", "decks", "remove"], "decks")?;
    let mut deck = args.str("deck").to_lowercase();
    let (now, store) = (ctx.core.clock.now().date(), &ctx.core.store);
    let today = now.to_string();
    let mut data = store.load("flashcards", json!({}))?;
    if action == "decks" {
        let rows: Vec<String> = data
            .obj()
            .iter()
            .map(|(d, c)| {
                let due = cards(c).iter().filter(|x| x.s("due") <= today.as_str()).count();
                format!("{d}: {} cards, {due} to practise today", cards(c).len())
            })
            .collect();
        return Ok(if rows.is_empty() {
            "No cards yet. Say, for example, 'make cards on cells'.".into()
        } else {
            rows.join("\n")
        });
    }
    if action == "add" {
        let text = |c: &Value, key| c.get(key).map(plain).unwrap_or_default();
        let new: Vec<(String, String)> = args
            .raw("cards")
            .map_or(&[][..], cards)
            .iter()
            .map(|c| (text(c, "question"), text(c, "answer")))
            .filter(|(q, a)| !q.is_empty() && !a.is_empty())
            .collect();
        if new.is_empty() {
            return Ok("I need at least one card with a question and an answer.".into());
        }
        if deck.is_empty() {
            deck = "general".into();
        }
        let counts = store.change("flashcards", json!({}), &format!("cards in {deck}"), |d| {
            let have = d.obj().entry(deck.clone()).or_insert_with(|| json!([])).as_array_mut()?;
            let known: Vec<String> = have.iter().map(|h| h.s("q").to_lowercase()).collect();
            let before = have.len();
            have.extend(
                new.iter()
                    .filter(|(q, _)| !known.contains(&q.to_lowercase()))
                    .map(|(q, a)| json!({"q": q, "a": a, "box": 0, "due": today})),
            );
            Some((have.len() - before, have.len()))
        })?;
        let Some((added, total)) = counts else { return Ok(format!("I could not read the deck '{deck}'.")) };
        let s = if added == 1 { "" } else { "s" };
        return Ok(format!("Added {added} card{s} to '{deck}', now {total}."));
    }
    let decks = data.obj();
    if !decks.contains_key(&deck) {
        match decks.keys().next() {
            Some(only) if deck.is_empty() && decks.len() == 1 => deck = only.clone(),
            _ => {
                let all = decks.keys().cloned().collect::<Vec<_>>().join(", ");
                let all = if all.is_empty() { "none" } else { &all };
                return Ok(format!("Which deck? You have: {all}."));
            }
        }
    }
    if action == "remove" {
        if args.str("deck").is_empty() {
            return Ok("Which deck should I remove?".into());
        }
        store.change("flashcards", json!({}), &format!("remove deck {deck}"), |d| {
            d.obj().shift_remove(&deck);
        })?;
        return Ok(format!("Removed the deck '{deck}'."));
    }
    let mut said = "";
    if action == "answer" {
        if !args.has("correct") {
            return Ok("Was the answer correct?".into());
        }
        let (right, asked) = (args.bool("correct", false), args.str("question").to_lowercase());
        let found = store.change("flashcards", json!({}), "flashcard answer", |d| {
            let Some(all) = d.get_mut(&deck).and_then(Value::as_array_mut) else { return false };
            let Some(i) = all.iter().position(|c| c.is_object() && c.s("q").to_lowercase() == asked) else {
                return false;
            };
            // A missed card goes to the back, so it returns today but not straight away.
            let mut card = all.remove(i);
            let step = if right {
                (card.n("box").max(0.0) as usize).saturating_add(1).min(WAIT.len() - 1)
            } else {
                0
            };
            card["box"] = step.into();
            card["due"] = now.checked_add_days(Days::new(WAIT[step])).unwrap_or(now).to_string().into();
            all.push(card);
            true
        })?;
        if !found {
            return Ok("That question is not in the deck. Repeat it exactly as it was given.".into());
        }
        said = "Noted. ";
        data = store.load("flashcards", json!({}))?;
    }
    let all = cards(&data[&deck]);
    let due: Vec<&Value> = all.iter().filter(|c| c.s("due") <= today.as_str()).collect();
    let Some(first) = due.first() else {
        let next = all.iter().map(|c| c.s("due")).min().unwrap_or("never");
        return Ok(format!("{said}Nothing left to practise in '{deck}' today. The next card is due {next}."));
    };
    Ok(format!(
        "{said}{} to go. Question: {} | Answer, not yet told to the user: {}",
        due.len(),
        first.s("q"),
        first.s("a")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;

    fn load(bed: &TestBed) -> Value {
        bed.core.store.load("flashcards", json!({})).unwrap()
    }

    fn two() -> Value {
        json!([{"question": "Capital of France?", "answer": "Paris"},
               {"question": "Capital of Spain?", "answer": "Madrid"}])
    }

    #[test]
    fn add_decks_quiz_remove_and_undo() {
        let bed = TestBed::with(register);
        let call = |a| bed.call("flashcards", a);
        assert!(call(json!({"action": "decks"})).contains("No cards yet"));
        assert_eq!(
            call(json!({"action": "add", "deck": "Capitals", "cards": two()})),
            "Added 2 cards to 'capitals', now 2."
        );
        assert_eq!(
            call(json!({"action": "add", "deck": "capitals", "cards": [two()[0]]})),
            "Added 0 cards to 'capitals', now 2."
        );
        assert_eq!(
            load(&bed)["capitals"][0],
            json!({"q": "Capital of France?", "a": "Paris", "box": 0, "due": "2026-03-10"})
        );
        assert_eq!(call(json!({"action": "decks"})), "capitals: 2 cards, 2 to practise today");
        let out = call(json!({"action": "quiz"})); // the only deck is implied
        assert!(out.starts_with("2 to go. Question: Capital of France? | Answer") && out.ends_with("Paris"));
        assert_eq!(call(json!({"action": "remove"})), "Which deck should I remove?");
        assert_eq!(call(json!({"action": "remove", "deck": "capitals"})), "Removed the deck 'capitals'.");
        assert_eq!(bed.core.store.undo(), "Undone: remove deck capitals");
        assert_eq!(load(&bed)["capitals"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn leitner_promotion_demotion_and_next_card() {
        let bed = TestBed::with(register);
        let old = json!({"capitals": [
            {"q": "Capital of France?", "a": "Paris", "box": 2, "due": "2026-03-09", "hint": "x"},
            {"q": "Capital of Spain?", "a": "Madrid", "box": 0, "due": "2026-03-10"},
            {"q": "Capital of Peru?", "a": "Lima", "box": 6, "due": "2026-03-10"}]});
        bed.core.store.change("flashcards", json!({}), "", |d| *d = old.clone()).unwrap();
        let answer = |q: &str, right: bool| {
            bed.call(
                "flashcards",
                json!({"action": "answer", "deck": "capitals", "question": q, "correct": right}),
            )
        };
        assert!(
            answer("capital of france?", true).starts_with("Noted. 2 to go. Question: Capital of Spain?")
        );
        let deck = load(&bed)["capitals"].clone();
        assert_eq!(deck[0], old["capitals"][1]);
        assert_eq!(
            deck[2],
            json!({"q": "Capital of France?", "a": "Paris", "box": 3, "due": "2026-03-17", "hint": "x"})
        );
        // A miss drops to box 0, stays due today and goes to the back of the deck.
        assert!(answer("Capital of Spain?", false).starts_with("Noted. 2 to go. Question: Capital of Peru?"));
        let deck = load(&bed)["capitals"].clone();
        assert_eq!(deck[2], json!({"q": "Capital of Spain?", "a": "Madrid", "box": 0, "due": "2026-03-10"}));
        // The top box does not overflow.
        answer("Capital of Peru?", true);
        let peru = load(&bed)["capitals"][2].clone();
        assert_eq!((&peru["box"], &peru["due"]), (&json!(6), &json!("2026-06-08")));
        bed.core.store.undo();
        assert_eq!(load(&bed)["capitals"], deck);
        assert!(answer("Capital of Spain?", true).starts_with("Noted. 1 to go. Question: Capital of Peru?"));
        assert_eq!(
            answer("Capital of Peru?", true),
            "Noted. Nothing left to practise in 'capitals' today. The next card is due 2026-03-11."
        );
        bed.time.set_now(chrono::NaiveDate::from_ymd_opt(2026, 3, 11).unwrap().and_hms_opt(9, 0, 0).unwrap());
        assert!(
            bed.call("flashcards", json!({"action": "quiz"}))
                .starts_with("1 to go. Question: Capital of Spain?")
        );
    }

    #[test]
    fn an_absurd_box_on_disk_does_not_overflow() {
        let bed = TestBed::with(register);
        let old = json!({"d": [{"q": "a", "a": "b", "box": 1e300, "due": "2026-03-10"}]});
        bed.core.store.change("flashcards", json!({}), "", |d| *d = old).unwrap();
        bed.call("flashcards", json!({"action": "answer", "question": "a", "correct": true}));
        assert_eq!(load(&bed)["d"][0]["box"], 6);
    }

    #[test]
    fn bad_input() {
        let bed = TestBed::with(register);
        let call = |a| bed.call("flashcards", a);
        assert_eq!(
            call(json!({"action": "add", "deck": "x", "cards": [{"question": "q"}]})),
            "I need at least one card with a question and an answer."
        );
        assert_eq!(call(json!({"action": "quiz"})), "Which deck? You have: none.");
        call(json!({"action": "add", "deck": "a", "cards": two()}));
        call(json!({"action": "add", "deck": "b", "cards": two()}));
        assert_eq!(call(json!({"action": "quiz"})), "Which deck? You have: a, b.");
        assert_eq!(
            call(json!({"action": "answer", "deck": "a", "question": "Capital of France?"})),
            "Was the answer correct?"
        );
        assert!(
            call(json!({"action": "answer", "deck": "a", "question": "Capital of Mars?", "correct": true}))
                .contains("not in the deck")
        );
    }
}
