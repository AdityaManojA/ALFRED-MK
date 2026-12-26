//! habits {habit: ["YYYY-MM-DD"]}, goals {title: {"aim","done","by","unit"}},
//! health {metric: [{"at": ISO minutes, "value", "unit"}]}.
use std::collections::BTreeMap;

use alfred_core::store::JsonExt;
use alfred_core::text::head;
use alfred_core::tool::{boolean, integer, number, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, bail, json};
use chrono::{Days, NaiveDate};

use crate::dates::parse_iso;

/// Summed per day; the rest are readings.
const ADD_UP: [&str; 5] = ["water", "steps", "calories", "coffee", "protein"];

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "habits",
            "Tracks daily habits and streaks: 'track a habit: reading', 'I did my workout', 'how \
             are my habits'.",
            habits,
        )
        .param("action", string("add | done | status | remove"))
        .param("habit", string("Short name, e.g. 'workout'."))
        .param("yesterday", boolean("With done: it was done yesterday."))
        .required(&["action"]),
    );
    reg.add(
        Tool::new(
            "goals",
            "Goals with a number to reach and the progress towards them: 'my goal is to save 50000 \
             by June', 'I read another book', 'how are my goals'. For something done every day use \
             habits.",
            goals,
        )
        .param("action", string("set | progress | status | remove"))
        .param("title", string("Short and always the same, e.g. 'read books'."))
        .param("amount", number("set: the number to reach. progress: how much to add (negative corrects)."))
        .param("unit", string("e.g. 'books', 'INR', 'km'."))
        .param("by", string("YYYY-MM-DD, if there is a deadline."))
        .required(&["action"]),
    );
    reg.add(
        Tool::new(
            "health_log",
            "Logs body figures and shows how they develop: weight, sleep hours, water, steps, mood \
             from 1 to 10. 'I weigh 74 kilos', 'I drank two glasses of water', 'how did I sleep \
             this week'. Records only; give no medical advice from it.",
            health_log,
        )
        .param("action", string("add | summary | remove_last"))
        .param("metric", string("One word: weight, sleep, water, steps, mood..."))
        .param("value", number(""))
        .param("unit", string("kg, hours, glasses... Always the same for a metric."))
        .param("days", integer("summary: how far back. Default 30."))
        .required(&["action"]),
    );
}

/// Python's f"{v:,.{places}f}".
fn commas(v: f64, places: usize) -> String {
    let plain = format!("{:.places$}", v.abs());
    let (whole, rest) = plain.split_at(plain.find('.').unwrap_or(plain.len()));
    let mut out = String::from(if v.is_sign_negative() { "-" } else { "" });
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out + rest
}

/// Up to two decimals, no trailing zeros.
fn num(v: f64) -> String {
    commas(v, 2).trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn back(day: NaiveDate, days: u64) -> NaiveDate {
    day.checked_sub_days(Days::new(days)).unwrap_or(NaiveDate::MIN)
}

/// Python's f"{v:g}" (six significant digits), for v >= 0.
fn general(v: f64) -> String {
    let zeros =
        |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { s }.to_owned();
    let sci = format!("{v:.5e}");
    let Some((mantissa, exp)) = sci.split_once('e') else { return sci };
    match exp.parse::<i32>() {
        Ok(e) if v != 0.0 && !(-4..6).contains(&e) => format!("{}e{e:+03}", zeros(mantissa)),
        Ok(e) => zeros(&format!("{v:.*}", (5 - e).max(0) as usize)),
        Err(_) => sci,
    }
}

// ---- habits ----
fn ticked(days: &[Value], day: NaiveDate) -> bool {
    let day = day.to_string();
    days.iter().any(|d| d.as_str() == Some(day.as_str()))
}

/// Days in a row up to today; a day not yet ticked today does not break it.
fn streak(days: &[Value], today: NaiveDate) -> u32 {
    let mut day = if ticked(days, today) { today } else { back(today, 1) };
    let mut n = 0;
    while ticked(days, day) {
        (n, day) = (n + 1, back(day, 1));
    }
    n
}

/// The habit meant by `name`: itself, else the only one holding all its words.
fn which(data: &serde_json::Map<String, Value>, name: &str) -> Res<String> {
    if data.contains_key(name) {
        return Ok(name.into());
    }
    let words: Vec<&str> =
        name.split_whitespace().filter(|w| !["my", "the", "a", "daily"].contains(w)).collect();
    let hits: Vec<&str> = data
        .keys()
        .filter(|h| !words.is_empty() && words.iter().all(|w| h.split_whitespace().any(|x| x == *w)))
        .map(String::as_str)
        .collect();
    match hits[..] {
        [] => Ok(name.into()),
        [one] => Ok(one.into()),
        _ => bail!("Which habit do you mean: {}?", hits.join(", ")),
    }
}

fn habits(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = args.choice("action", &["add", "done", "status", "remove"], "status")?;
    let name = args.str("habit").to_lowercase();
    let (today, store) = (ctx.core.clock.now().date(), &ctx.core.store);
    if action == "status" {
        let mut data = store.load("habits", json!({}))?;
        let rows: Vec<String> = data
            .obj()
            .iter_mut()
            .map(|(h, d)| {
                let d = d.as_array().map_or(&[][..], Vec::as_slice);
                let state = if ticked(d, today) { "done today" } else { "not yet today" };
                format!("{h}: {state}, streak {}", streak(d, today))
            })
            .collect();
        return Ok(if rows.is_empty() {
            "No habits yet. Say, for example, 'track a habit: reading'.".into()
        } else {
            rows.join("\n")
        });
    }
    if name.is_empty() {
        return Ok("Which habit?".into());
    }
    let day = if args.bool("yesterday", false) { back(today, 1) } else { today };
    let label = format!("{action} habit {name}");
    let (key, n) = store.change("habits", json!({}), &label, |data| -> Res<_> {
        let data = data.obj();
        if action == "remove" {
            return Ok((data.shift_remove(&name).map(|_| name.clone()), 0));
        }
        let key = if action == "done" { which(data, &name)? } else { name.clone() };
        let Some(days) = data.entry(key.clone()).or_insert_with(|| json!([])).as_array_mut() else {
            bail!("I could not read the habit '{key}'.");
        };
        if action == "done" && !ticked(days, day) {
            days.push(day.to_string().into());
        }
        let n = streak(days, today);
        Ok((Some(key), n))
    })??;
    Ok(match key {
        None => format!("There is no habit called '{name}'."),
        Some(key) if action == "remove" => format!("Stopped tracking {key}."),
        Some(key) if action == "add" => format!("Tracking '{key}'."),
        Some(key) => format!("'{key}' ticked. Streak: {n} day{}.", if n == 1 { "" } else { "s" }),
    })
}

// ---- goals ----
fn goal_line(title: &str, g: &Value, today: NaiveDate) -> String {
    let (done, aim, by) = (g.n("done"), g.n("aim"), g.s("by"));
    let head = format!("{title}: {} of {} {}", num(done), num(aim), g.s("unit"));
    let share = if aim > 0.0 { done / aim * 100.0 } else { 0.0 };
    let mut out = format!("{} ({share:.0}%)", head.trim());
    let left = aim - done;
    if left <= 0.0 {
        out += ", reached";
    } else if let Some(end) = parse_iso(by) {
        let days = (end - today).num_days();
        if days > 0 {
            out += &format!(", {} a week to make it by {by}", num(left / (days as f64 / 7.0).max(1.0)));
        } else {
            out += &format!(", was due {by}");
        }
    }
    out
}

fn goals(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = args.choice("action", &["set", "progress", "status", "remove"], "status")?;
    let title = args.str("title").to_lowercase();
    let (today, store) = (ctx.core.clock.now().date(), &ctx.core.store);
    if action == "status" {
        let mut data = store.load("goals", json!({}))?;
        let rows: Vec<String> = data.obj().iter().map(|(t, g)| goal_line(t, g, today)).collect();
        if rows.is_empty() {
            return Ok("No goals yet. Say, for example, 'my goal is to read 12 books by December'.".into());
        }
        let text = rows.join("\n");
        ctx.show("Goals", &text);
        return Ok(text);
    }
    if title.is_empty() {
        return Ok("Which goal?".into());
    }
    if action == "remove" {
        let gone = store.change("goals", json!({}), &format!("remove goal {title}"), |d| {
            d.obj().shift_remove(&title).is_some()
        })?;
        return Ok(if gone {
            format!("Removed the goal '{title}'.")
        } else {
            format!("There is no goal called '{title}'.")
        });
    }
    let amount = args.num("amount", 0.0)?;
    let by = match args.str("by").as_str() {
        "" => String::new(),
        text => match parse_iso(text) {
            Some(day) => day.to_string(),
            None => bail!("I need the date as YYYY-MM-DD."),
        },
    };
    if !(amount.abs() > 0.0 && amount.abs() < 1e15) || (action == "set" && amount < 0.0) {
        return Ok("How much?".into());
    }
    let unit = args.str("unit");
    let label = format!("{action} goal {title}");
    let out = store.change("goals", json!({}), &label, |data| {
        let data = data.obj();
        if action == "set" {
            let mut goal = data.get(&title).cloned().unwrap_or_default();
            let done = goal.get("done").cloned().unwrap_or_else(|| json!(0));
            let by = if by.is_empty() { goal.s("by").to_owned() } else { by };
            let unit = if unit.is_empty() { goal.s("unit").to_owned() } else { unit };
            let fields = goal.obj();
            fields.insert("aim".into(), amount.into());
            fields.insert("done".into(), done);
            fields.insert("by".into(), by.into());
            fields.insert("unit".into(), unit.into());
            data.insert(title.clone(), goal);
        } else if let Some(goal) = data.get_mut(&title).filter(|g| g.is_object()) {
            let done = ((goal.n("done") + amount) * 100.0).round() / 100.0;
            goal["done"] = if done > 0.0 { json!(done) } else { json!(0) };
        } else {
            let all = data.keys().cloned().collect::<Vec<_>>().join(", ");
            let all = if all.is_empty() { "none" } else { &all };
            return format!("There is no goal called '{title}'. You have: {all}.");
        }
        goal_line(&title, &data[&title], today) + "."
    })?;
    Ok(out)
}

// ---- health ----
fn health_line(metric: &str, log: &[Value], days: u64, today: NaiveDate) -> String {
    let start = back(today, days - 1).to_string();
    let rows: Vec<&Value> = log.iter().filter(|e| e.s("at") >= start.as_str()).collect();
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return format!("{metric}: nothing in the last {days} days");
    };
    let unit = last.s("unit");
    let figure = |v: f64| format!("{metric}: {} {unit}", num(v)).trim_end().to_owned();
    if ADD_UP.contains(&metric) {
        let mut per_day: BTreeMap<&str, f64> = BTreeMap::new();
        for e in &rows {
            *per_day.entry(head(e.s("at"), 10)).or_default() += e.n("value");
        }
        let average = per_day.values().sum::<f64>() / per_day.len() as f64;
        let now = per_day.get(today.to_string().as_str()).copied().unwrap_or(0.0);
        return format!(
            "{} today, {} on average over {} logged days",
            figure(now),
            num(average),
            per_day.len()
        );
    }
    let mut out = format!("{} on {}", figure(last.n("value")), head(last.s("at"), 10));
    if rows.len() > 1 {
        let average = rows.iter().map(|e| e.n("value")).sum::<f64>() / rows.len() as f64;
        let change = last.n("value") - first.n("value");
        let sign = if change.is_sign_negative() { "" } else { "+" };
        out += &format!(
            ", average {}, change {sign}{} since {}",
            num(average),
            commas(change, 1),
            head(first.s("at"), 10)
        );
    }
    out
}

fn health_log(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = args.choice("action", &["add", "summary", "remove_last"], "summary")?;
    let metric = args.str("metric").to_lowercase();
    let (now, store) = (ctx.core.clock.now(), &ctx.core.store);
    let today = now.date();
    if action == "add" {
        let value = args.num("value", -1.0)?;
        if metric.is_empty() || !(0.0..1e7).contains(&value) {
            return Ok("What did you measure, and what was it?".into());
        }
        let at = now.format("%Y-%m-%dT%H:%M").to_string();
        let given = args.str("unit");
        return store.change("health", json!({}), &format!("{metric} {}", general(value)), |data| {
            let Some(log) = data.obj().entry(metric.clone()).or_insert_with(|| json!([])).as_array_mut()
            else {
                bail!("I could not read the log for {metric}.");
            };
            let before = log.last().map(|e| e.s("unit").to_owned());
            let unit =
                if given.is_empty() { before.clone().unwrap_or_default() } else { given }.to_lowercase();
            if let Some(before) = before.filter(|b| *b != unit) {
                let before = if before.is_empty() { "plain numbers" } else { &before };
                return Ok(format!(
                    "{metric} is logged in {before}. Give the figure in that, so the entries can \
                     be compared."
                ));
            }
            log.push(json!({"at": at, "value": value, "unit": unit}));
            Ok(format!("Logged. {}.", health_line(&metric, log, 30, today)))
        })?;
    }
    if action == "remove_last" {
        let gone = store.change("health", json!({}), &format!("remove last {metric}"), |d| {
            d.get_mut(&metric).and_then(Value::as_array_mut).and_then(Vec::pop)
        })?;
        return Ok(match gone {
            Some(e) => format!("Removed {} from {metric}.", num(e.n("value"))),
            None => format!("Nothing is logged for '{metric}'."),
        });
    }
    let days = args.int("days", 30)?.clamp(1, 3650) as u64;
    let mut data = store.load("health", json!({}))?;
    let rows: Vec<String> = data
        .obj()
        .iter()
        .filter(|(m, _)| metric.is_empty() || **m == metric)
        .filter_map(|(m, log)| {
            let log = log.as_array().filter(|l| !l.is_empty())?;
            Some(health_line(m, log, days, today))
        })
        .collect();
    if rows.is_empty() {
        let tail = if metric.is_empty() { String::new() } else { format!(" for {metric}") };
        return Ok(format!("Nothing is logged{tail} yet."));
    }
    let text = rows.join("\n");
    ctx.show("Health log", &text);
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;
    use alfred_core::{Event, EventKind};

    // Today is 2026-03-10 in every test bed.
    const TODAY: &str = "2026-03-10";

    fn day(n: u64) -> String {
        back(parse_iso(TODAY).unwrap(), n).to_string()
    }

    fn load(bed: &TestBed, name: &str) -> Value {
        bed.core.store.load(name, json!({})).unwrap()
    }

    fn seed(bed: &TestBed, name: &str, v: &Value) {
        bed.core.store.change(name, json!({}), "", |d| *d = v.clone()).unwrap();
    }

    fn shown(bed: &TestBed) -> String {
        match bed.seen(EventKind::ShowContent).last() {
            Some(Event::ShowContent { title, .. }) => title.clone(),
            _ => String::new(),
        }
    }

    #[test]
    fn habit_add_done_status_remove_and_undo() {
        let bed = TestBed::with(register);
        let call = |a| bed.call("habits", a);
        assert!(call(json!({"action": "status"})).contains("No habits yet"));
        assert_eq!(call(json!({"action": "add", "habit": "Reading"})), "Tracking 'reading'.");
        assert_eq!(
            call(json!({"action": "done", "habit": "reading", "yesterday": true})),
            "'reading' ticked. Streak: 1 day."
        );
        assert_eq!(
            call(json!({"action": "done", "habit": "my reading"})),
            "'reading' ticked. Streak: 2 days."
        );
        assert_eq!(call(json!({"action": "status"})), "reading: done today, streak 2");
        assert_eq!(load(&bed, "habits"), json!({"reading": [day(1), day(0)]}));
        bed.time.set_now(parse_iso("2026-03-11").unwrap().and_hms_opt(7, 0, 0).unwrap());
        assert_eq!(call(json!({"action": "status"})), "reading: not yet today, streak 2");
        assert_eq!(call(json!({"action": "remove", "habit": "reading"})), "Stopped tracking reading.");
        assert_eq!(bed.core.store.undo(), "Undone: remove habit reading");
        assert!(load(&bed, "habits").get("reading").is_some());
        assert_eq!(call(json!({"action": "remove", "habit": "chess"})), "There is no habit called 'chess'.");
        assert_eq!(call(json!({"action": "done"})), "Which habit?");
        assert!(call(json!({"action": "dance", "habit": "x"})).contains("Unknown action"));
    }

    #[test]
    fn habit_streak_across_a_gap() {
        let today = parse_iso(TODAY).unwrap();
        let run = |days: &[u64]| streak(&days.iter().map(|n| json!(day(*n))).collect::<Vec<_>>(), today);
        assert_eq!((run(&[5, 4, 2, 1, 0]), run(&[2, 1]), run(&[3, 2])), (3, 2, 0));
    }

    #[test]
    fn habit_ambiguous_match_asks() {
        let bed = TestBed::with(register);
        let old = json!({"morning run": [day(1)], "evening run": []});
        seed(&bed, "habits", &old);
        assert_eq!(
            bed.call("habits", json!({"action": "done", "habit": "run"})),
            "Which habit do you mean: morning run, evening run?"
        );
        assert_eq!(load(&bed, "habits"), old);
        assert!(bed.core.store.undo_labels().is_empty());
        assert_eq!(
            bed.call("habits", json!({"action": "done", "habit": "the morning run"})),
            "'morning run' ticked. Streak: 2 days."
        );
        assert_eq!(load(&bed, "habits"), json!({"morning run": [day(1), day(0)], "evening run": []}));
    }

    #[test]
    fn goal_set_progress_status_remove_and_undo() {
        let bed = TestBed::with(register);
        let call = |a| bed.call("goals", a);
        assert!(call(json!({"action": "status"})).contains("No goals yet"));
        assert_eq!(
            call(json!({"action": "set", "title": "Read Books", "amount": 12, "unit": "books"})),
            "read books: 0 of 12 books (0%)."
        );
        assert_eq!(
            call(json!({"action": "progress", "title": "read books", "amount": "3"})),
            "read books: 3 of 12 books (25%)."
        );
        assert_eq!(
            load(&bed, "goals"),
            json!({"read books": {"aim": 12.0, "done": 3.0, "by": "", "unit": "books"}})
        );
        assert_eq!(call(json!({"action": "status"})), "read books: 3 of 12 books (25%)");
        assert_eq!(shown(&bed), "Goals");
        assert!(
            call(json!({"action": "progress", "title": "read books", "amount": 9})).ends_with("reached.")
        );
        bed.core.store.undo();
        assert_eq!(load(&bed, "goals")["read books"]["done"], json!(3.0));
        assert_eq!(
            call(json!({"action": "remove", "title": "read books"})),
            "Removed the goal 'read books'."
        );
        assert_eq!(
            call(json!({"action": "remove", "title": "read books"})),
            "There is no goal called 'read books'."
        );
    }

    #[test]
    fn goal_deadline_and_old_shape_survive() {
        let bed = TestBed::with(register);
        let by = "2026-05-19"; // 70 days ahead
        let old = json!({"save": {"aim": 50000, "done": 20000, "by": by, "unit": "INR", "colour": "red"},
                         "run": {"aim": 100.0, "done": 0, "by": "", "unit": "km"}});
        seed(&bed, "goals", &old);
        assert_eq!(
            bed.call("goals", json!({"action": "progress", "title": "run", "amount": 5})),
            "run: 5 of 100 km (5%)."
        );
        assert_eq!(load(&bed, "goals")["save"], old["save"]);
        assert!(
            bed.call("goals", json!({"action": "status"}))
                .contains(&format!("save: 20,000 of 50,000 INR (40%), 3,000 a week to make it by {by}"))
        );
        bed.call("goals", json!({"action": "set", "title": "save", "amount": 60000}));
        assert_eq!(
            load(&bed, "goals")["save"],
            json!({"aim": 60000.0, "done": 20000, "by": by, "unit": "INR", "colour": "red"})
        );
    }

    #[test]
    fn goal_bad_input() {
        let bed = TestBed::with(register);
        let call = |a| bed.call("goals", a);
        assert_eq!(call(json!({"action": "set", "title": "x"})), "How much?");
        assert_eq!(call(json!({"action": "set", "title": "x", "amount": "lots"})), "'lots' is not a number.");
        assert_eq!(
            call(json!({"action": "set", "title": "x", "amount": 5, "by": "June"})),
            "I need the date as YYYY-MM-DD."
        );
        assert_eq!(call(json!({"action": "progress", "amount": 1})), "Which goal?");
        assert!(
            call(json!({"action": "progress", "title": "x", "amount": 1})).contains("no goal called 'x'")
        );
        assert_eq!(load(&bed, "goals"), json!({}));
    }

    #[test]
    fn health_add_summary_remove_last_and_undo() {
        let bed = TestBed::with(register);
        let call = |a| bed.call("health_log", a);
        assert_eq!(call(json!({"action": "summary"})), "Nothing is logged yet.");
        assert_eq!(
            call(json!({"action": "add", "metric": "Weight", "value": 74, "unit": "KG"})),
            "Logged. weight: 74 kg on 2026-03-10."
        );
        assert_eq!(
            call(json!({"action": "add", "metric": "weight", "value": "73.5"})),
            "Logged. weight: 73.5 kg on 2026-03-10, average 73.75, change -0.5 since 2026-03-10."
        );
        call(json!({"action": "add", "metric": "water", "value": 2, "unit": "glasses"}));
        call(json!({"action": "add", "metric": "water", "value": 3}));
        assert_eq!(
            call(json!({"action": "summary", "metric": "water", "days": 7})),
            "water: 5 glasses today, 5 on average over 1 logged days"
        );
        assert_eq!(shown(&bed), "Health log");
        assert_eq!(call(json!({"action": "summary"})).matches('\n').count(), 1);
        assert_eq!(call(json!({"action": "remove_last", "metric": "water"})), "Removed 3 from water.");
        assert_eq!(bed.core.store.undo(), "Undone: remove last water");
        let water = load(&bed, "health")["water"].clone();
        assert_eq!((water[0]["value"].as_f64(), water[1]["value"].as_f64()), (Some(2.0), Some(3.0)));
        assert_eq!(
            call(json!({"action": "remove_last", "metric": "steps"})),
            "Nothing is logged for 'steps'."
        );
    }

    #[test]
    fn health_unit_must_stay_the_same_and_old_shape_survives() {
        let bed = TestBed::with(register);
        let call = |a| bed.call("health_log", a);
        let old = json!({"weight": [{"at": format!("{}T08:00", day(40)), "value": 76.0, "unit": "kg"}],
                         "mood": [{"at": format!("{}T21:30", day(1)), "value": 7.0, "unit": "", "why": "x"}]});
        seed(&bed, "health", &old);
        assert!(
            call(json!({"action": "add", "metric": "weight", "value": 165, "unit": "lbs"}))
                .starts_with("weight is logged in kg.")
        );
        assert!(
            call(json!({"action": "add", "metric": "mood", "value": 8, "unit": "points"}))
                .contains("plain numbers")
        );
        assert_eq!(load(&bed, "health"), old);
        assert_eq!(
            call(json!({"action": "summary", "metric": "weight", "days": 7})),
            "weight: nothing in the last 7 days"
        );
        call(json!({"action": "add", "metric": "mood", "value": 8}));
        let data = load(&bed, "health");
        assert_eq!((&data["weight"], &data["mood"][0]), (&old["weight"], &old["mood"][0]));
        assert_eq!(data["mood"][1], json!({"at": "2026-03-10T09:00", "value": 8.0, "unit": ""}));
        assert_eq!(
            call(json!({"action": "add", "metric": "weight"})),
            "What did you measure, and what was it?"
        );
        assert_eq!(
            call(json!({"action": "add", "metric": "weight", "value": "heavy"})),
            "'heavy' is not a number."
        );
    }

    #[test]
    fn numbers_read_like_python() {
        assert_eq!((num(1234567.5), num(100.0), num(0.0)), ("1,234,567.5".into(), "100".into(), "0".into()));
        assert_eq!(commas(-1234.0, 1), "-1,234.0");
        for (v, want) in [
            (0.0, "0"),
            (74.0, "74"),
            (73.456789, "73.4568"),
            (100000.0, "100000"),
            (1234567.0, "1.23457e+06"),
            (999999.9, "1e+06"),
            (0.00001, "1e-05"),
        ] {
            assert_eq!(general(v), want);
        }
    }
}
