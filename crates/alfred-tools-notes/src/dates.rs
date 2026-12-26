//! important_dates: store "dates", [{"title", "date": "YYYY-MM-DD", "yearly", "year_known"}].
use alfred_core::store::JsonExt;
use alfred_core::tool::{boolean, integer, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, bail, json};
use chrono::{Datelike, NaiveDate, TimeDelta};

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "important_dates",
            "Remembers birthdays, anniversaries and deadlines ('Mum's birthday is 3 May', 'whose \
             birthday is next'), and counts with dates ('how many days until 20 June', 'what day \
             is 90 days from now').",
            important_dates,
        )
        .param("action", string("add | upcoming | remove | count"))
        .param("title", string("e.g. \"Mum's birthday\"."))
        .param(
            "date",
            string("YYYY-MM-DD, or MM-DD when the year is not known. For count: the date asked about."),
        )
        .param("yearly", boolean("False for a one-off such as a deadline or passport expiry. Default true."))
        .param("other_date", string("count: the second date, if not today."))
        .param("days", integer("count: days to add to the date (or to today); negative goes back."))
        .required(&["action"]),
    );
}

/// YYYY-MM-DD or YYYYMMDD, nothing looser (as Python's date.fromisoformat).
pub(crate) fn parse_iso(text: &str) -> Option<NaiveDate> {
    let format = match text.len() {
        10 => "%Y-%m-%d",
        8 => "%Y%m%d",
        _ => return None,
    };
    let day = NaiveDate::parse_from_str(text, format).ok()?;
    (day.format(format).to_string() == text).then_some(day)
}

pub(crate) fn iso(text: &str) -> Res<NaiveDate> {
    match parse_iso(text) {
        Some(day) => Ok(day),
        None => bail!("I need dates as YYYY-MM-DD, or MM-DD for a birthday without its year."),
    }
}

/// The coming occurrence; a one-off keeps its own day. 29 February falls on the 28th.
fn next(first: NaiveDate, yearly: bool, today: NaiveDate) -> NaiveDate {
    if !yearly {
        return first;
    }
    let in_year = |y| first.with_year(y).or_else(|| NaiveDate::from_ymd_opt(y, 2, 28)).unwrap_or(first);
    let this = in_year(today.year());
    if this >= today { this } else { in_year(today.year() + 1) }
}

fn when(days: i64) -> String {
    match days {
        0 => "today".into(),
        1 => "tomorrow".into(),
        -1 => "yesterday".into(),
        d if d > 0 => format!("in {d} days"),
        d => format!("{} days ago", -d),
    }
}

/// (days away, text) for everything within `days` days, soonest first. An entry whose date
/// cannot be read is left out.
fn coming(data: &[Value], days: i64, today: NaiveDate) -> Vec<(i64, String)> {
    let mut out: Vec<(i64, String)> = data
        .iter()
        .filter_map(|e| {
            let first = parse_iso(e.s("date"))?;
            let day = next(first, e.b("yearly"), today);
            let away = (day - today).num_days();
            let years = day.year() - first.year();
            let turns = if e.b("yearly") && e.b("year_known") && years != 0 {
                format!(" ({years} years)")
            } else {
                String::new()
            };
            (0..=days).contains(&away).then(|| (away, format!("{}{turns}", e.s("title"))))
        })
        .collect();
    out.sort();
    out
}

fn important_dates(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = args.choice("action", &["add", "upcoming", "remove", "count"], "upcoming")?;
    let (title, raw, today) = (args.str("title"), args.str("date"), ctx.core.clock.now().date());
    let known = raw.len() > 5;
    // A birthday is often given without its year. 2000 is a leap year, so 02-29 is accepted.
    let day = match raw.as_str() {
        "" => None,
        r if known => Some(iso(r)?),
        r => Some(iso(&format!("2000-{r}"))?),
    };
    let store = &ctx.core.store;
    if action == "count" {
        let plus = args.int("days", 0)?;
        if plus != 0 {
            let end = TimeDelta::try_days(plus)
                .and_then(|d| day.unwrap_or(today).checked_add_signed(d))
                .filter(|d| (1..=9999).contains(&d.year()));
            let Some(end) = end else { bail!("That is too far away to count.") };
            return Ok(format!("{}.", end.format("%A, %d %B %Y")));
        }
        let Some(day) = day.filter(|_| known) else {
            return Ok("Which date? I need it with its year.".into());
        };
        let other = match args.str("other_date").as_str() {
            "" => today,
            o => iso(o)?,
        };
        let (first, last) = (day.min(other), day.max(other));
        let n = (last - first).num_days();
        return Ok(format!(
            "{n} days ({} weeks and {} days) between {} and {}.",
            n / 7,
            n % 7,
            first.format("%d %B %Y"),
            last.format("%A, %d %B %Y")
        ));
    }
    let lower = title.to_lowercase();
    if action == "add" {
        let Some(day) = day.filter(|_| !title.is_empty()) else {
            return Ok("What is the occasion, and on which date?".into());
        };
        let yearly = args.bool("yearly", true) || !known;
        let entry = json!({"title": title, "date": day.to_string(), "yearly": yearly, "year_known": known});
        store.change("dates", json!([]), &format!("date {title}"), |data| {
            let data = data.arr();
            data.retain(|e| e.s("title").to_lowercase() != lower);
            data.push(entry);
        })?;
        let nxt = next(day, yearly, today);
        let away = when((nxt - today).num_days());
        return Ok(format!("Noted: {title}, {}, {away}.", nxt.format("%A, %d %B %Y")));
    }
    if action == "remove" {
        let gone = store.change("dates", json!([]), &format!("remove {title}"), |data| {
            let data = data.arr();
            let before = data.len();
            data.retain(|e| e.s("title").to_lowercase() != lower);
            before - data.len()
        })?;
        return Ok(if gone > 0 {
            format!("Removed {title}.")
        } else {
            format!("There is no date called '{title}'.")
        });
    }
    let mut data = store.load("dates", json!([]))?;
    let rows: Vec<String> = coming(data.arr(), 366, today)
        .into_iter()
        .filter(|(_, text)| text.to_lowercase().contains(&lower))
        .take(15)
        .map(|(away, text)| format!("{text}: {}", when(away)))
        .collect();
    if rows.is_empty() {
        let tail = if title.is_empty() { String::new() } else { format!(" for '{title}'") };
        return Ok(format!("No dates are coming up{tail}."));
    }
    let text = rows.join("\n");
    ctx.show("Important dates", &text);
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;
    use alfred_core::{Event, EventKind};

    fn load(bed: &TestBed) -> Value {
        bed.core.store.load("dates", json!([])).unwrap()
    }

    fn d(text: &str) -> NaiveDate {
        parse_iso(text).unwrap()
    }

    #[test]
    fn add_upcoming_remove_and_undo() {
        // Today is Tuesday 2026-03-10.
        let bed = TestBed::with(register);
        let call = |a| bed.call("important_dates", a);
        let old = json!([{"title": "Passport expiry", "date": "2026-04-19", "yearly": false, "year_known": true, "note": "x"},
                         {"title": "Old deadline", "date": "2020-01-01", "yearly": false, "year_known": true}]);
        bed.core.store.change("dates", json!([]), "", |v| *v = old.clone()).unwrap();
        assert_eq!(
            call(json!({"action": "add", "title": "Mum's birthday", "date": "1996-03-13"})),
            "Noted: Mum's birthday, Friday, 13 March 2026, in 3 days."
        );
        assert_eq!(
            call(json!({"action": "add", "title": "Sam", "date": "03-10"})),
            "Noted: Sam, Tuesday, 10 March 2026, today."
        );
        let data = load(&bed);
        assert_eq!((&data[0], &data[1]), (&old[0], &old[1]));
        assert_eq!(
            data[2],
            json!({"title": "Mum's birthday", "date": "1996-03-13", "yearly": true, "year_known": true})
        );
        assert_eq!(
            data[3],
            json!({"title": "Sam", "date": "2000-03-10", "yearly": true, "year_known": false})
        );
        let text = "Sam: today\nMum's birthday (30 years): in 3 days\nPassport expiry: in 40 days";
        assert_eq!(call(json!({"action": "upcoming"})), text);
        assert_eq!(
            bed.seen(EventKind::ShowContent).last(),
            Some(&Event::ShowContent { title: "Important dates".into(), text: text.into() })
        );
        assert_eq!(
            call(json!({"action": "upcoming", "title": "mum"})),
            "Mum's birthday (30 years): in 3 days"
        );
        // Adding the same title again replaces it instead of making a second entry.
        call(json!({"action": "add", "title": "sam", "date": "2030-01-05", "yearly": false}));
        assert_eq!(load(&bed).as_array().unwrap().len(), 4);
        assert_eq!(call(json!({"action": "remove", "title": "SAM"})), "Removed SAM.");
        assert_eq!(bed.core.store.undo(), "Undone: remove SAM");
        assert_eq!(load(&bed).as_array().unwrap().len(), 4);
        assert_eq!(call(json!({"action": "remove", "title": "nobody"})), "There is no date called 'nobody'.");
        bed.time.set_now(d("2026-03-13").and_hms_opt(8, 0, 0).unwrap());
        assert_eq!(call(json!({"action": "upcoming", "title": "mum"})), "Mum's birthday (30 years): today");
    }

    #[test]
    fn twenty_ninth_of_february() {
        let leap = d("2000-02-29");
        assert_eq!(next(leap, true, d("2027-01-10")), d("2027-02-28"));
        assert_eq!(next(leap, true, d("2027-03-01")), d("2028-02-29"));
        assert_eq!(next(leap, true, d("2028-02-01")), d("2028-02-29"));
        let data = [
            json!({"title": "Leo", "date": "2000-02-29", "yearly": true, "year_known": true}),
            json!({"title": "Broken", "date": "soon", "yearly": true}),
        ];
        assert_eq!(coming(&data, 30, d("2027-02-20")), [(8, "Leo (27 years)".to_owned())]);
        assert!(coming(&data, 5, d("2027-02-20")).is_empty());
        let bed = TestBed::with(register);
        assert!(
            bed.call("important_dates", json!({"action": "add", "title": "Ada", "date": "02-29"}))
                .starts_with("Noted: Ada, ")
        );
        assert_eq!(
            load(&bed)[0],
            json!({"title": "Ada", "date": "2000-02-29", "yearly": true, "year_known": false})
        );
        assert_eq!(coming(load(&bed).as_array().unwrap(), 366, d("2026-03-10"))[0].1, "Ada");
    }

    #[test]
    fn count() {
        let bed = TestBed::with(register);
        let call = |a| bed.call("important_dates", a);
        assert_eq!(
            call(json!({"action": "count", "date": "2027-01-01", "other_date": "2027-03-01"})),
            "59 days (8 weeks and 3 days) between 01 January 2027 and Monday, 01 March 2027."
        );
        assert_eq!(
            call(json!({"action": "count", "date": "2027-01-01", "days": 90})),
            "Thursday, 01 April 2027."
        );
        assert_eq!(call(json!({"action": "count", "days": -1})), "Monday, 09 March 2026.");
        assert!(
            call(json!({"action": "count", "date": "2026-03-20"}))
                .starts_with("10 days (1 weeks and 3 days) between ")
        );
        assert_eq!(call(json!({"action": "count", "days": 99_999_999})), "That is too far away to count.");
    }

    #[test]
    fn bad_input() {
        let bed = TestBed::with(register);
        let call = |a| bed.call("important_dates", a);
        assert!(
            call(json!({"action": "add", "title": "x", "date": "3 May"}))
                .starts_with("I need dates as YYYY-MM-DD")
        );
        assert!(call(json!({"action": "add", "title": "x", "date": "5-3"})).starts_with("I need dates"));
        assert_eq!(call(json!({"action": "add", "title": "x"})), "What is the occasion, and on which date?");
        assert_eq!(call(json!({"action": "count", "date": "05-03"})), "Which date? I need it with its year.");
        assert_eq!(call(json!({"action": "upcoming"})), "No dates are coming up.");
        assert_eq!(load(&bed), json!([]));
    }
}
