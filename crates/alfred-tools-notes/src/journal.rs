//! journal: [{"at": ISO minutes, "text"}].
use alfred_core::store::JsonExt;
use alfred_core::tool::string;
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, json};
use chrono::NaiveDateTime;

use crate::dates::iso;

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "journal",
            "The user's private diary: 'dear diary', 'write in my journal that...', 'what did I \
             write last Friday', 'when did I write about the trip'. Notes and links for work go \
             to intel_notes.",
            journal,
        )
        .param("action", string("write | read"))
        .param("text", string("write: the entry in the user's own words, complete. read: words to look for."))
        .param("date", string("read: YYYY-MM-DD. Without date or text the last five entries."))
        .required(&["action"]),
    );
}

/// "Friday, 06 March 2026, 21:15"; a stamp that cannot be read is shown as it is.
fn when(at: &str) -> String {
    ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(at, f).ok())
        .map_or_else(|| at.to_owned(), |t| t.format("%A, %d %B %Y, %H:%M").to_string())
}

fn journal(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = args.choice("action", &["write", "read"], "read")?;
    let (text, store) = (args.str("text"), &ctx.core.store);
    if action == "write" {
        if text.is_empty() {
            return Ok("What should I write?".into());
        }
        let at = ctx.core.clock.now().format("%Y-%m-%dT%H:%M").to_string();
        store.change("journal", json!([]), "journal entry", |log| {
            log.arr().push(json!({"at": at, "text": text}));
        })?;
        return Ok("Written in your journal.".into());
    }
    let mut log = store.load("journal", json!([]))?;
    let log = log.arr();
    if !args.str("date").is_empty() {
        let day = iso(&args.str("date"))?.to_string();
        log.retain(|e| e.s("at").starts_with(&day));
    }
    let lower = text.to_lowercase();
    log.retain(|e| {
        let entry = e.s("text").to_lowercase();
        lower.split_whitespace().all(|w| entry.contains(w))
    });
    if log.is_empty() {
        return Ok("There is no such entry in your journal.".into());
    }
    let rows: Vec<String> = log[log.len().saturating_sub(5)..]
        .iter()
        .map(|e| format!("{}\n{}", when(e.s("at")), e.s("text")))
        .collect();
    let out = rows.join("\n\n");
    ctx.show("Journal", &out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;
    use alfred_core::{Event, EventKind};

    #[test]
    fn write_read_and_undo() {
        let bed = TestBed::with(register);
        let call = |a| bed.call("journal", a);
        let old = json!([{"at": "2026-03-06T21:15", "text": "Booked the trip to Goa.", "mood": 1},
                         {"at": "2026-03-07T08:00", "text": "Slept badly."}]);
        bed.core.store.change("journal", json!([]), "", |d| *d = old.clone()).unwrap();
        assert_eq!(
            call(json!({"action": "write", "text": "Started the new job."})),
            "Written in your journal."
        );
        let log = bed.core.store.load("journal", json!([])).unwrap();
        assert_eq!((&log[0], &log[1]), (&old[0], &old[1]));
        assert_eq!(log[2], json!({"at": "2026-03-10T09:00", "text": "Started the new job."}));
        assert_eq!(
            call(json!({"action": "read", "date": "2026-03-06"})),
            "Friday, 06 March 2026, 21:15\nBooked the trip to Goa."
        );
        assert!(call(json!({"action": "read", "text": "TRIP goa"})).ends_with("Booked the trip to Goa."));
        assert_eq!(call(json!({"action": "read"})).matches("\n\n").count(), 2);
        assert!(matches!(
            bed.seen(EventKind::ShowContent).last(),
            Some(Event::ShowContent { title, .. }) if title == "Journal"
        ));
        assert_eq!(bed.core.store.undo(), "Undone: journal entry");
        assert_eq!(bed.core.store.load("journal", json!([])).unwrap(), old);
    }

    #[test]
    fn bad_input() {
        let bed = TestBed::with(register);
        assert_eq!(bed.call("journal", json!({"action": "write"})), "What should I write?");
        assert!(
            bed.call("journal", json!({"action": "read", "date": "last Friday"}))
                .starts_with("I need dates as")
        );
        assert_eq!(
            bed.call("journal", json!({"action": "read", "text": "unicorn"})),
            "There is no such entry in your journal."
        );
    }
}
