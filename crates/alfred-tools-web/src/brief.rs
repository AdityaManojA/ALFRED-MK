//! daily_brief and day_review: facts from the services and stores, each part optional.
//! Neither marks anything as delivered.
use std::sync::mpsc;
use std::time::{Duration, Instant};

use alfred_core::geo::{Near, best_place, split_city, whose};
use alfred_core::net::Req;
use alfred_core::store::JsonExt;
use alfred_core::text::{commas, parse_date};
use alfred_core::time::Workers;
use alfred_core::tool::{Scheduling, boolean, plain, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, json};
use chrono::{Datelike, Days, Months, NaiveDate, NaiveDateTime, Timelike};

use crate::calendar::day_name;

/// The whole briefing waits this long for its sections, then goes without.
const BOUND_S: f64 = 6.0;
const SKY: [(i64, &str); 10] = [
    (0, "clear"),
    (3, "partly cloudy"),
    (48, "foggy"),
    (57, "drizzling"),
    (67, "raining"),
    (77, "snowing"),
    (82, "showery"),
    (86, "snowing"),
    (99, "stormy"),
    (i64::MAX, "unsettled"),
];

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "daily_brief",
            "The morning or daily briefing in one go: greeting, weather, unread mail, today's \
             reminders and calendar, dates due and the preferred news. Use for 'good morning', \
             'daily brief', 'what does my day look like', 'status report'. Call it alone: it \
             already covers weather, mail, reminders and news. Not for changing what the briefing \
             contains.",
            daily_brief,
        )
        .param("city", string("Only when the user names one; leave out for their own city."))
        .param("include_email", boolean("Include unread mail. Default true."))
        .param("include_weather", boolean("Include the weather. Default true."))
        .param("include_reminders", boolean("Include today's reminders. Default true."))
        .param("include_system", boolean("Include processor, memory and battery. Default false."))
        .scheduling(Scheduling::WhenIdle)
        .declare_behavior()
        .once_per_request(),
    );
    reg.add(
        Tool::new(
            "day_review",
            "Reviews the user's day: tasks done and open, habits, spending, and what is planned \
             tomorrow. Use for 'how was my day', 'wrap up my day', 'evening review'. The morning \
             briefing is daily_brief.",
            day_review,
        )
        .once_per_request(),
    );
}

// ---- what is due: important dates and regular payments ----
/// The coming occurrence; a one-off keeps its own day. 29 February falls on the 28th.
fn next_date(first: NaiveDate, yearly: bool, today: NaiveDate) -> Option<NaiveDate> {
    if !yearly {
        return Some(first);
    }
    let on = |year| first.with_year(year).or_else(|| NaiveDate::from_ymd_opt(year, 2, 28));
    on(today.year()).filter(|d| *d >= today).or_else(|| on(today.year() + 1))
}

/// The first payment day on or after today; the 31st falls on a shorter month's last day.
fn next_payment(first: NaiveDate, every: &str, today: NaiveDate) -> Option<NaiveDate> {
    if first >= today {
        return Some(first);
    }
    let step: i32 = match every {
        "week" => return today.checked_add_days(Days::new((first - today).num_days().rem_euclid(7) as u64)),
        "month" => 1,
        "quarter" => 3,
        "year" => 12,
        _ => return None,
    };
    let months = (today.year() - first.year()) * 12 + today.month() as i32 - first.month() as i32;
    let mut n = months.div_euclid(step) * step;
    loop {
        let day = first.checked_add_months(Months::new(u32::try_from(n).ok()?))?;
        if day >= today {
            return Some(day);
        }
        n += step;
    }
}

fn stored(ctx: &ToolCtx, name: &str, default: Value) -> Value {
    ctx.core.store.load(name, default.clone()).unwrap_or_else(|e| {
        log::warn!("briefing store {name} unreadable: {e}");
        default
    })
}

/// (days away, text) for dates and payments within `days` days. Bad rows are skipped.
fn coming(ctx: &ToolCtx, days: i64, today: NaiveDate) -> Vec<(i64, String)> {
    let mut out = vec![];
    for e in stored(ctx, "dates", json!([])).as_array().into_iter().flatten() {
        let Some(first) = parse_date(e.s("date")) else { continue };
        let Some(day) = next_date(first, e.b("yearly"), today) else { continue };
        let Some(title) = e.get("title").map(plain) else { continue };
        let years = day.year() - first.year();
        let turns = if e.b("yearly") && e.b("year_known") && years != 0 {
            format!(" ({years} years)")
        } else {
            String::new()
        };
        out.push(((day - today).num_days(), format!("{title}{turns}")));
    }
    for (title, s) in stored(ctx, "subscriptions", json!({})).as_object().into_iter().flatten() {
        let every = s.get("every").map_or_else(|| "month".into(), plain);
        let day = parse_date(s.s("first")).and_then(|first| next_payment(first, &every, today));
        let amount = s.get("amount").and_then(|a| plain(a).parse::<f64>().ok());
        let (Some(day), Some(amount)) = (day, amount) else { continue };
        let cost = format!("{} {}", commas(amount, 2), s.s("currency"));
        out.push(((day - today).num_days(), format!("{title} {}", cost.trim())));
    }
    out.retain(|(away, _)| (0..=days).contains(away));
    out.sort();
    out
}

fn events(ctx: &ToolCtx, day: NaiveDate) -> Vec<String> {
    let iso = day.to_string();
    let data = stored(ctx, "calendar", json!([]));
    let on = data.as_array().into_iter().flatten().filter(|e| e.s("date") == iso);
    on.map(|e| format!("{} {}", e.s("time"), e.s("title")).trim().to_owned()).collect()
}

fn tasks(ctx: &ToolCtx, day: NaiveDate) -> Vec<String> {
    let Some(scheduler) = ctx.services.scheduler.get() else { return vec![] };
    let line = |t: &Value| {
        let payload = &t["payload"];
        let what = if payload.is_object() { payload.s("message") } else { payload.as_str().unwrap_or("") };
        let what = if what.is_empty() { t.s("name") } else { what };
        let time: String = t.s("trigger_time").chars().skip(11).take(5).collect();
        format!("{time} {what}").trim().to_owned()
    };
    scheduler.due_on(day).iter().map(line).collect()
}

// ---- daily_brief sections: each is one sentence without its full stop, or "" ----
fn greeting(ctx: &ToolCtx, now: NaiveDateTime) -> String {
    let part = match now.hour() {
        4..12 => "Good morning",
        12..17 => "Good afternoon",
        17..22 => "Good evening",
        _ => "Hello",
    };
    let name = ctx.core.config.user_name();
    let name = if name.is_empty() { name } else { format!(", {name}") };
    format!("{part}{name}. It is {}", day_name(now.date()))
}

/// The city, and what best_place needs.
fn city(args: &Args, ctx: &ToolCtx) -> (String, Near) {
    let memory = || {
        let m = ctx.services.memory.get()?;
        m.get("identity", "city").filter(|c| !c.is_empty()).or_else(|| m.get("identity", "location"))
    };
    let saved = [ctx.core.config.str("city"), ctx.core.config.str("default_city")];
    let saved = saved.into_iter().find(|c| !c.is_empty()).or_else(memory).unwrap_or_default();
    whose(&args.str("city"), saved.trim())
}

fn weather(ctx: &ToolCtx, city: &str, near: &Near) -> Res<String> {
    let key = format!("brief_weather:city={}", city.to_lowercase());
    if let Some(Value::String(hit)) = ctx.core.cache.get(&key) {
        return Ok(hit);
    }
    let (name, region) = split_city(city);
    let req =
        Req::get("https://geocoding-api.open-meteo.com/v1/search").query("name", name).query("count", 10);
    let found = ctx.core.net.json(&req.timeout(4.0))?;
    let Some(place) = best_place(&found, region, near) else { return Ok(String::new()) };
    let req = Req::get("https://api.open-meteo.com/v1/forecast")
        .query("latitude", &place["latitude"])
        .query("longitude", &place["longitude"])
        .query("current", "temperature_2m,weather_code")
        .query("timezone", "auto")
        .query("forecast_days", 1)
        .query("daily", "temperature_2m_max,temperature_2m_min,precipitation_probability_max");
    let data = ctx.core.net.json(&req.timeout(4.0))?;
    let (now, daily) = (&data["current"], &data["daily"]);
    let (Some(temp), Some(code), Some(high), Some(low)) = (
        now["temperature_2m"].as_f64(),
        now["weather_code"].as_f64(),
        daily["temperature_2m_max"][0].as_f64(),
        daily["temperature_2m_min"][0].as_f64(),
    ) else {
        return Ok(String::new());
    };
    let sky = SKY.iter().find(|(c, _)| code as i64 <= *c).map_or("unsettled", |(_, w)| w);
    let mut name = if place.s("name").is_empty() { city } else { place.s("name") }.to_owned();
    // not the place most people mean: he must be able to hear which one it is
    if *place != found["results"][0] && !place.s("country").is_empty() {
        name += &format!(", {},", place.s("country"));
    }
    let round = |x: f64| x.round_ties_even() as i64;
    let mut text = format!(
        "In {name} it is {} degrees and {sky}, with a high of {} and a low of {}",
        round(temp),
        round(high),
        round(low)
    );
    let rain = daily["precipitation_probability_max"][0].as_f64().unwrap_or(0.0);
    if rain >= 40.0 {
        text += &format!(" and a {} percent chance of rain", round(rain));
    }
    ctx.core.cache.put(&key, json!(text), 900.0);
    Ok(text)
}

fn mail(ctx: &ToolCtx) -> Res<String> {
    let Some(mail) = ctx.services.mail.get().filter(|m| m.configured()) else { return Ok(String::new()) };
    let (total, items) = mail.unread(3)?;
    if total == 0 {
        return Ok("There is no unread email".into());
    }
    let or = |s: &str, d: &str| if s.is_empty() { d.to_owned() } else { s.to_owned() };
    let latest: Vec<String> = items
        .iter()
        .take(3)
        .map(|m| format!("{} about {}", or(&m.sender, "someone"), or(&m.subject, "no subject")))
        .collect();
    let mut text = if total == 1 {
        "There is 1 unread email".to_owned()
    } else {
        format!("There are {total} unread emails")
    };
    if !latest.is_empty() {
        text += &format!(". Latest: {}", latest.join("; "));
    }
    Ok(text)
}

fn news(ctx: &ToolCtx) -> Res<String> {
    let (Some(memory), Some(search)) = (ctx.services.memory.get(), ctx.services.search.get()) else {
        return Ok(String::new());
    };
    let Some(topic) = memory.get("preferences", "briefing_preference").filter(|t| !t.is_empty()) else {
        return Ok(String::new());
    };
    let items = search.news(&topic, 1)?;
    Ok(items.first().map(|i| format!("In the news: {}", i.title.trim_end_matches('.'))).unwrap_or_default())
}

/// The charge of the first BAT* in the folder; a desktop has none.
fn linux_battery(folder: &std::path::Path) -> Option<u8> {
    let mut supplies: Vec<_> = std::fs::read_dir(folder).ok()?.flatten().collect();
    supplies.retain(|e| e.file_name().to_string_lossy().starts_with("BAT"));
    let first = supplies.iter().map(|e| e.path()).min()?;
    std::fs::read_to_string(first.join("capacity")).ok()?.trim().parse().ok()
}

/// "... 80%; discharging ..." from pmset; a desktop Mac has no such line.
fn battery(ctx: &ToolCtx) -> Option<u8> {
    if cfg!(target_os = "linux") {
        return linux_battery(std::path::Path::new("/sys/class/power_supply"));
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = ctx.core.proc.run(&alfred_core::proc::Cmd::new(["pmset", "-g", "batt"])).text();
    let (before, _) = out.split_once('%')?;
    before.split_whitespace().last()?.parse().ok()
}

fn system(ctx: &ToolCtx) -> Res<String> {
    let mut sys = sysinfo::System::new().map_err(|e| alfred_core::AlfredError::internal(e.to_string()))?;
    sys.refresh_cpu_usage();
    ctx.wait(0.25); // processor use is the difference between two readings
    sys.refresh_cpu_usage();
    sys.refresh_memory();
    let memory = sys.used_memory() as f64 * 100.0 / sys.total_memory().max(1) as f64;
    let mut text = format!(
        "The computer is using {:.0} percent of its processor and {memory:.0} percent of its memory",
        sys.global_cpu_usage()
    );
    if let Some(left) = battery(ctx) {
        text += &format!(", and the battery is at {left} percent");
    }
    Ok(text)
}

fn listed(label: &str, found: Vec<String>) -> String {
    if found.is_empty() { String::new() } else { format!("{label}: {}", found.join("; ")) }
}

fn due(ctx: &ToolCtx, today: NaiveDate) -> String {
    let rows = coming(ctx, 1, today);
    let part = |label: &str, away: i64| {
        let texts: Vec<&str> = rows.iter().filter(|r| r.0 == away).map(|r| r.1.as_str()).collect();
        (!texts.is_empty()).then(|| format!("{label}: {}", texts.join(", ")))
    };
    [part("Due today", 0), part("Due tomorrow", 1)].into_iter().flatten().collect::<Vec<_>>().join(". ")
}

type Read = Box<dyn FnOnce(&ToolCtx) -> Res<String> + Send>;
type Section = (&'static str, Box<dyn FnOnce() -> Res<String> + Send>);

/// Runs the sections side by side; one that fails or is late is left out. Order is kept.
fn gather(jobs: Vec<Section>, workers: &dyn Workers, bound_s: f64) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs_f64(bound_s);
    let waiting: Vec<_> = jobs
        .into_iter()
        .map(|(name, job)| {
            let (tx, rx) = mpsc::channel();
            workers.spawn("brief", Box::new(move || drop(tx.send(job()))));
            (name, rx)
        })
        .collect();
    let mut out = vec![];
    for (name, rx) in waiting {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Ok(text)) if !text.is_empty() => out.push(text),
            Ok(Ok(_)) => {}
            Ok(Err(e)) => log::warn!("briefing section {name} failed: {:?}", e.kind),
            Err(_) => log::warn!("briefing section {name} was too slow or broke"),
        }
    }
    out
}

fn daily_brief(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let now = ctx.core.clock.now();
    let today = now.date();
    let (city, near) = if args.bool("include_weather", true) { city(args, ctx) } else { Default::default() };
    let mut jobs: Vec<Section> = vec![];
    let mut add = |name, job: Read| {
        let ctx = ctx.clone();
        jobs.push((name, Box::new(move || job(&ctx))));
    };
    if !city.is_empty() {
        add("weather", Box::new(move |c| weather(c, &city, &near)));
    }
    if args.bool("include_email", true) {
        add("mail", Box::new(mail));
    }
    if args.bool("include_reminders", true) {
        add("reminders", Box::new(move |c| Ok(listed("Reminders today", tasks(c, today)))));
    }
    add("calendar", Box::new(move |c| Ok(listed("On the calendar today", events(c, today)))));
    add("due", Box::new(move |c| Ok(due(c, today))));
    add("news", Box::new(news));
    if args.bool("include_system", false) {
        add("system", Box::new(system));
    }
    let mut parts = vec![greeting(ctx, now)];
    parts.extend(gather(jobs, ctx.core.workers.as_ref(), BOUND_S));
    let parts: Vec<String> = parts.iter().map(|p| format!("{p}.")).collect();
    ctx.show("Daily brief", &parts.join("\n"));
    Ok(parts.join(" "))
}

fn day_review(_: &Args, ctx: &ToolCtx) -> Res<String> {
    let today = ctx.core.clock.now().date();
    let tomorrow = today + Days::new(1);
    let mut lines = vec![];
    let lists = stored(ctx, "lists", json!({}));
    let todo: Vec<&Value> =
        lists["to-do"].as_array().into_iter().flatten().filter(|t| t.is_object()).collect();
    let texts = |done: bool| -> Vec<String> {
        todo.iter()
            .filter(|t| t.b("done") == done)
            .map(|t| t.get("text").map(plain).unwrap_or_default())
            .collect()
    };
    let (done, still) = (texts(true), texts(false));
    if !done.is_empty() {
        lines.push(format!("Ticked off the to-do list: {}", done.join(", ")));
    }
    if !still.is_empty() {
        let shown = still.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
        let more = if still.len() > 8 { format!(" and {} more", still.len() - 8) } else { String::new() };
        lines.push(format!("Still open: {shown}{more}"));
    }
    let habits = stored(ctx, "habits", json!({}));
    if let Some(habits) = habits.as_object().filter(|h| !h.is_empty()) {
        let iso = today.to_string();
        let left: Vec<&str> = habits
            .iter()
            .filter(|(_, days)| !days.as_array().is_some_and(|d| d.iter().any(|d| d.as_str() == Some(&iso))))
            .map(|(name, _)| name.as_str())
            .collect();
        let mut line = format!("Habits: {} of {} done", habits.len() - left.len(), habits.len());
        if !left.is_empty() {
            line += &format!("; not yet: {}", left.join(", "));
        }
        lines.push(line);
    }
    let mut spent: Vec<(String, f64)> = vec![];
    let iso = today.to_string();
    for e in stored(ctx, "expenses", json!([])).as_array().into_iter().flatten() {
        if e.s("date") != iso {
            continue;
        }
        let (currency, amount) = (e.s("currency"), e.n("amount"));
        match spent.iter_mut().find(|(c, _)| c == currency) {
            Some((_, sum)) => *sum += amount,
            None => spent.push((currency.to_owned(), amount)),
        }
    }
    if !spent.is_empty() {
        let sums: Vec<String> =
            spent.iter().map(|(c, v)| format!("{} {c}", commas(*v, 2)).trim().to_owned()).collect();
        lines.push(format!("Spent today: {}", sums.join(" and ")));
    }
    let had = events(ctx, today);
    if !had.is_empty() {
        lines.push(format!("Today's calendar: {}", had.join("; ")));
    }
    let mut ahead = events(ctx, tomorrow);
    ahead.extend(coming(ctx, 1, today).into_iter().filter(|r| r.0 == 1).map(|r| r.1));
    ahead.extend(tasks(ctx, tomorrow));
    ahead.sort();
    let ahead = if ahead.is_empty() { "nothing planned".into() } else { ahead.join("; ") };
    lines.push(format!("Tomorrow: {ahead}"));
    let text: Vec<String> = lines.iter().map(|l| format!("{l}.")).collect();
    let text = text.join("\n");
    ctx.show("Your day", &text);
    Ok(text)
}

#[cfg(test)]
mod tests;
