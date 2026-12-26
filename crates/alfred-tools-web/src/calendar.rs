//! calendar_sync: the local agenda in ~/.alfred/calendar.json.
use alfred_core::store::JsonExt;
use alfred_core::text::parse_date;
use alfred_core::tool::{integer, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, bail, json, tool::Scheduling};
use chrono::{Days, NaiveDate, NaiveTime};

pub(crate) fn day_name(d: NaiveDate) -> String {
    d.format("%A %-d %B").to_string()
}

fn when(e: &Value) -> String {
    format!("{} {}", e.s("date"), e.s("time"))
}

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "calendar_sync",
            "The local agenda of meetings and events: 'what's on my calendar', 'schedule a meeting', \
             'when is my next appointment', 'remove the dentist appointment'.",
            calendar_sync,
        )
        .param("action", string("list | add | next | remove"))
        .param("title", string("Title of the event."))
        .param("date", string("YYYY-MM-DD. Default today."))
        .param("time", string("HH:MM, 24-hour. Default 10:00."))
        .param("duration_minutes", integer("Length in minutes. Default 30."))
        .required(&["action"])
        .scheduling(Scheduling::WhenIdle)
        .declare_behavior(),
    );
}

fn calendar_sync(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = match args.str("action").to_lowercase().as_str() {
        "add" | "create" | "schedule" => "add",
        "next" => "next",
        "remove" | "delete" | "cancel" => "remove",
        _ => "list",
    };
    let (title, raw, now) = (args.str("title"), args.str("date").to_lowercase(), ctx.core.clock.now());
    let day = match raw.as_str() {
        "" | "today" => Some(now.date()),
        "tomorrow" => Some(now.date() + Days::new(1)),
        text => parse_date(text).filter(|_| text.len() == 10),
    };
    let at = NaiveTime::parse_from_str(&args.str_or("time", "10:00"), "%H:%M").ok();
    let (Some(day), Some(at)) = (day, at) else {
        bail!("Give the date as year-month-day and the time as hours:minutes.")
    };
    let at = at.format("%H:%M").to_string();
    let iso = day.to_string();

    if action == "add" {
        if title.is_empty() {
            bail!("What should the event be called?")
        }
        let minutes = args.int("duration_minutes", 30)?.max(1);
        let label = format!("add '{title}' to the calendar");
        ctx.core.store.change("calendar", json!([]), &label, |data| {
            let events = data.arr();
            let stamp = format!("evt_{}", now.format("%Y%m%d%H%M%S"));
            // two events added in the same second must not share an id
            let taken = events.iter().any(|e| e.s("id") == stamp);
            let id = if taken { format!("{stamp}_{}", events.len()) } else { stamp };
            events.push(json!({"id": id, "title": title, "date": iso, "time": at, "duration": minutes,
                               "created_at": now.format("%Y-%m-%dT%H:%M:%S").to_string()}));
            events.sort_by_key(when);
        })?;
        return Ok(format!("Added '{title}' on {} at {at}.", day_name(day)));
    }

    let data = ctx.core.store.load("calendar", json!([]))?;
    let mut events: Vec<&Value> = data.as_array().into_iter().flatten().filter(|e| e.is_object()).collect();
    events.sort_by_key(|e| when(e));
    if action == "next" {
        let from = now.format("%Y-%m-%d %H:%M").to_string();
        let Some(next) = events.iter().find(|e| when(e) >= from) else {
            return Ok("Nothing is coming up on the calendar.".into());
        };
        let on = parse_date(next.s("date")).map_or_else(|| next.s("date").to_owned(), day_name);
        return Ok(format!("Next is '{}' on {on} at {}.", next.s("title"), next.s("time")));
    }

    if action == "remove" {
        if title.is_empty() {
            bail!("Which event should I remove?")
        }
        let wanted = title.to_lowercase();
        let hits: Vec<Value> = events
            .iter()
            .filter(|e| {
                e.s("title").to_lowercase().contains(&wanted) && (raw.is_empty() || e.s("date") == iso)
            })
            .map(|e| (*e).clone())
            .collect();
        if hits.is_empty() {
            return Ok(format!("There is no event matching '{title}'."));
        }
        if hits.len() > 1 && raw.is_empty() {
            let mut days: Vec<&str> = hits.iter().map(|e| e.s("date")).collect();
            days.sort_unstable();
            days.dedup();
            return Ok(format!("{} events match '{title}', on {}. Which date?", hits.len(), days.join(", ")));
        }
        let names: Vec<String> = hits.iter().map(|e| format!("'{}'", e.s("title"))).collect();
        let label = format!("remove '{title}' from the calendar");
        ctx.core
            .store
            .change("calendar", json!([]), &label, |data| data.arr().retain(|e| !hits.contains(e)))?;
        return Ok(format!("Removed {} from the calendar.", names.join(", ")));
    }

    let lines: Vec<String> = events
        .iter()
        .filter(|e| e.s("date") == iso)
        .map(|e| {
            let minutes = e.get("duration").map_or_else(|| "30".into(), alfred_core::tool::plain);
            format!("{} {} ({minutes} minutes)", e.s("time"), e.s("title"))
        })
        .collect();
    if lines.is_empty() {
        return Ok(format!("Nothing is on the calendar for {}.", day_name(day)));
    }
    ctx.show(&format!("Calendar: {}", day_name(day)), &lines.join("\n"));
    let s = if lines.len() == 1 { "" } else { "s" };
    Ok(format!("{} event{s} on {}: {}.", lines.len(), day_name(day), lines.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;

    const TODAY: &str = "2026-12-26";
    const TOMORROW: &str = "2026-12-27";

    fn bed() -> TestBed {
        let bed = TestBed::with(register);
        bed.time.set_now(parse_date(TODAY).unwrap().and_hms_opt(8, 30, 0).unwrap());
        bed
    }

    fn saved(bed: &TestBed) -> Value {
        bed.core.store.load("calendar", json!([])).unwrap()
    }

    #[test]
    fn round_trip() {
        let bed = bed();
        let call = |args: Value| bed.call("calendar_sync", args);
        assert_eq!(call(json!({"action": "list"})), "Nothing is on the calendar for Saturday 26 December.");
        assert_eq!(call(json!({"action": "next"})), "Nothing is coming up on the calendar.");
        assert_eq!(
            call(json!({"action": "add", "title": "Design sync", "time": "14:30", "duration_minutes": 45})),
            "Added 'Design sync' on Saturday 26 December at 14:30."
        );
        assert_eq!(
            call(json!({"action": "add", "title": "Dentist", "date": TOMORROW})),
            "Added 'Dentist' on Sunday 27 December at 10:00."
        );
        assert_eq!(
            saved(&bed)[0],
            json!({"id": "evt_20261226083000", "title": "Design sync", "date": TODAY, "time": "14:30",
                   "duration": 45, "created_at": "2026-12-26T08:30:00"})
        );
        assert_eq!(saved(&bed)[1]["id"], "evt_20261226083000_1");
        assert_eq!(
            call(json!({"action": "list"})),
            "1 event on Saturday 26 December: 14:30 Design sync (45 minutes)."
        );
        assert_eq!(
            call(json!({"action": "next"})),
            "Next is 'Design sync' on Saturday 26 December at 14:30."
        );
        assert_eq!(
            call(json!({"action": "remove", "title": "design"})),
            "Removed 'Design sync' from the calendar."
        );
        assert_eq!(call(json!({"action": "next"})), "Next is 'Dentist' on Sunday 27 December at 10:00.");
        assert_eq!(bed.core.store.undo(), "Undone: remove 'design' from the calendar");
        assert_eq!(saved(&bed).as_array().unwrap().len(), 2);
    }

    #[test]
    fn refusals() {
        let bed = bed();
        let call = |args: Value| bed.call("calendar_sync", args);
        assert_eq!(call(json!({"action": "add"})), "What should the event be called?");
        assert_eq!(call(json!({"action": "remove"})), "Which event should I remove?");
        assert_eq!(call(json!({"action": "remove", "title": "x"})), "There is no event matching 'x'.");
        assert!(call(json!({"action": "add", "title": "x", "date": "soon"})).contains("year-month-day"));
        assert!(call(json!({"action": "add", "title": "x", "time": "4pm"})).contains("hours:minutes"));
        call(json!({"action": "add", "title": "Review", "date": TODAY}));
        call(json!({"action": "add", "title": "Review", "date": TOMORROW}));
        assert_eq!(
            call(json!({"action": "remove", "title": "review"})),
            "2 events match 'review', on 2026-12-26, 2026-12-27. Which date?"
        );
        assert_eq!(
            call(json!({"action": "remove", "title": "review", "date": TOMORROW})),
            "Removed 'Review' from the calendar."
        );
        assert_eq!(saved(&bed).as_array().unwrap().len(), 1);
        assert_eq!(call(json!({})), "Missing: action.");
    }
}
