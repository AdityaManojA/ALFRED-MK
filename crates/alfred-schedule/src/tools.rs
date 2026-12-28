//! schedule_task, reminder (both on the scheduler's ledger) and timer.
use std::sync::Arc;

use alfred_core::bus::Level;
use alfred_core::store::JsonExt;
use alfred_core::text::{close_matches, head};
use alfred_core::time::TimerId;
use alfred_core::tool::{boolean, number, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, bail, json};
use chrono::NaiveDateTime;
use parking_lot::Mutex;

use crate::scheduler;
use crate::when::{clock12, parse_schedule, spoken_when, without_prefix};

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "schedule_task",
            "Sets a spoken reminder from a phrase: 'in 10 minutes', 'at 23:35', 'every day at 8:00 AM', \
             'tomorrow at 9 am'. Any other day needs the reminder tool. Put the whole request in text. \
             action_type='job': at that time you do the work in text yourself and report, as in 'every \
             morning at 8 sum up the news'. action_type='macro' pastes paste_text into target_app. Both \
             ask on screen.",
            schedule_task,
        )
        .param("text", string("What to say or do, with the time: 'in 20 minutes to call Sam'."))
        .param("schedule", string("The time phrase, when it is not in text."))
        .param("action_type", string("'job' or 'macro'; omit for a reminder."))
        .param("target_app", string("Macro: app or window-title keyword."))
        .param("target_tab", string("Macro: browser tab-title keyword."))
        .param("paste_text", string("Macro: the text."))
        .param("hit_run", boolean("Macro: press Enter after it. Default true.")),
    );
    reg.add(
        Tool::new(
            "reminder",
            "Lists or cancels reminders, those from schedule_task included: 'what reminders do I \
             have', 'stop the vitamins reminder'. Also sets one for an exact date and time that you \
             worked out yourself; for 'in ten minutes' or 'every day at eight' use schedule_task.",
            reminder,
        )
        .param("action", string("set | list | cancel. Default set."))
        .param("date", string("Date as YYYY-MM-DD. Needed for set; narrows cancel."))
        .param("time", string("Time as HH:MM, 24 hour. Needed for set; narrows cancel."))
        .param("message", string("What to remind the user of. With cancel: words from the reminder.")),
    );
    // shortcut: timers live in memory and end with the app; put them on the scheduler ledger if
    // they must survive a restart.
    let timers = Arc::new(Mutex::new(Timers::default()));
    reg.add(
        Tool::new(
            "timer",
            "Countdown timers (several at once, each with a label) and a stopwatch: 'set a timer \
             for ten minutes', 'pasta timer', 'how long is left', 'cancel the pasta timer'. Use \
             schedule_task for a reminder with a message or a clock time.",
            move |args: &Args, ctx: &ToolCtx| timer(&timers, args, ctx),
        )
        .param("action", string("start | cancel | status | stopwatch_start | stopwatch_stop"))
        .param("seconds", number("Length in seconds, for start."))
        .param("label", string("Short name such as 'pasta'."))
        .param("all", boolean("With cancel: cancel every timer."))
        .required(&["action"])
        .repeat(5),
    );
}

fn schedule_task(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let (text, phrase) = (args.str("text"), args.str("schedule"));
    let now = ctx.core.clock.now();
    // when the time came from 'schedule', text may still repeat it, or start with 'remind me to'
    let (when, recurrence, message): (NaiveDateTime, &str, String) = match parse_schedule(&phrase, now) {
        Some((when, recurrence, _)) => {
            let rest = parse_schedule(&text, now).map_or_else(|| without_prefix(&text), |(_, _, rest)| rest);
            (when, recurrence, if rest.is_empty() { text } else { rest })
        }
        // both together: 'tomorrow' may be in one and 'at 9 am' in the other
        None => match parse_schedule(format!("{phrase} {text}").trim(), now) {
            Some((when, recurrence, rest)) => {
                (when, recurrence, parse_schedule(&text, now).map_or(rest, |(_, _, rest)| rest))
            }
            None => bail!(
                "I need a time such as 'in 10 minutes', 'at 7:30 pm', 'tomorrow at 9 am' or 'every day \
                 at 8 am'. For another day use the reminder tool with the exact date. Weekly and other \
                 repeats are not supported. If the day is only part of the message, put the time alone \
                 in schedule."
            ),
        },
    };
    let scheduler = ctx.services.scheduler.need()?;
    let said = if recurrence == "daily" {
        format!("Every day at {}", clock12(when))
    } else {
        alfred_core::text::title_case(&spoken_when(when, now))
    };
    if args.str("action_type").to_lowercase() == "macro" || !args.str("paste_text").is_empty() {
        let (app, tab, paste) = (args.str("target_app"), args.str("target_tab"), args.str("paste_text"));
        if (app.is_empty() && tab.is_empty()) || paste.is_empty() {
            bail!("A macro needs a target app and the text to paste.");
        }
        if ctx.platform.name() == "linux" && ctx.platform.frontmost().0.is_empty() {
            bail!("I cannot type into other apps on this system. I can set a reminder or a job instead.");
        }
        let payload = json!({"target_app": app, "target_tab": tab, "paste_text": paste,
                             "hit_run": args.bool("hit_run", true)});
        scheduler.add("scheduled macro", when, recurrence, "macro", payload)?;
        return Ok(format!(
            "Macro scheduled. {said}, it will ask for confirmation on screen before it runs."
        ));
    }
    if message.is_empty() {
        bail!("What should the reminder say?");
    }
    if args.str("action_type").to_lowercase() == "job" {
        // Always confirmed: a job uses tools later, perhaps with nobody there, and may not plant more jobs.
        let (key, title) = (format!("schedule_job:{when}:{message}"), format!("Let Alfred do this: {said}"));
        let text = message.clone();
        return Ok(ctx.confirm(&key, &title, &message, move || {
            scheduler.add("scheduled job", when, recurrence, "job", text.clone().into())?;
            Ok(format!("Job scheduled. {said}: {text}."))
        }));
    }
    scheduler.add("voice reminder", when, recurrence, "reminder", message.clone().into())?;
    Ok(format!("Reminder set. {said}: {message}."))
}

/// Launch agents the previous version left behind, one per old reminder. Counted only.
fn stale_plists(ctx: &ToolCtx) -> usize {
    let agents = ctx.core.paths.user_home().join("Library/LaunchAgents");
    let Ok(files) = std::fs::read_dir(agents) else { return 0 };
    files
        .flatten()
        .filter(|f| {
            let name = f.file_name();
            let name = name.to_string_lossy();
            name.starts_with("com.alfred.reminder.") && name.ends_with(".plist")
        })
        .count()
}

/// "take vitamins, every day at 8:00 AM"
fn describe(task: &Value, now: NaiveDateTime) -> String {
    let mut said = scheduler::message(task);
    if said.is_empty() {
        said = task.s("name").to_owned();
    }
    if task.s("action_type") == "job" {
        said = format!("job: {said}");
    }
    match scheduler::due(task) {
        Some(at) if task.s("recurrence") == "daily" => format!("{said}, every day at {}", clock12(at)),
        Some(at) => format!("{said}, {}", spoken_when(at, now)),
        None => said,
    }
}

fn list_reminders(ctx: &ToolCtx) -> Res<String> {
    let now = ctx.core.clock.now();
    let all: Vec<String> =
        ctx.services.scheduler.need()?.tasks(true).iter().map(|t| describe(t, now)).collect();
    Ok(if all.is_empty() { "No reminders are set.".into() } else { format!("{}.", all.join("; ")) })
}

fn cancel_reminder(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let scheduler = ctx.services.scheduler.need()?;
    let now = ctx.core.clock.now();
    let (want, date, time) =
        (args.str("message").to_lowercase(), args.str("date"), format!("T{}", args.str("time")));
    let mut hits = scheduler.tasks(true);
    hits.retain(|t| {
        let at = t.s("trigger_time");
        describe(t, now).to_lowercase().contains(&want) && at.starts_with(&date) && at.contains(&time)
    });
    let mut said: Vec<String> = hits.iter().map(|t| describe(t, now)).collect();
    said.dedup(); // exact copies cannot be told apart: cancel them together
    match said.as_slice() {
        [] => Ok(format!("No reminder matches. Reminders: {}", list_reminders(ctx)?)),
        [one] => {
            for t in &hits {
                scheduler.cancel(t.s("id"))?;
            }
            Ok(format!("Cancelled: {one}."))
        }
        _ => Ok(format!("Several match: {}. Which one?", said.join("; "))),
    }
}

fn reminder(args: &Args, ctx: &ToolCtx) -> Res<String> {
    match args.choice("action", &["set", "list", "cancel"], "set")?.as_str() {
        "list" => return list_reminders(ctx),
        "cancel" => return cancel_reminder(args, ctx),
        _ => {}
    }
    for key in ["date", "time"] {
        if args.str(key).is_empty() {
            bail!("Missing: {key}.");
        }
    }
    let stamp = format!("{} {}", args.str("date"), args.str("time"));
    let Some(when) = ["%Y-%m-%d %H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %I:%M %p"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(&stamp, f).ok())
    else {
        bail!("I could not read that date or time. Use YYYY-MM-DD and HH:MM.");
    };
    let now = ctx.core.clock.now();
    if when <= now {
        bail!("That time has already passed.");
    }
    let message = args.str("message");
    let message = head(&message, 200);
    if message.is_empty() {
        bail!("What should the reminder say?");
    }
    ctx.services.scheduler.need()?.add("reminder", when, "once", "reminder", message.into())?;
    let mut out = format!("Reminder set for {}.", spoken_when(when, now));
    let old = stale_plists(ctx);
    if old > 0 {
        let s = if old == 1 { "" } else { "s" };
        out += &format!(
            " Note: {old} reminder file{s} from the previous version remain in Library, \
             LaunchAgents, named com.alfred.reminder. They can repeat old reminders and are safe \
             to delete by hand."
        );
    }
    Ok(out)
}

// ---- timers ----
/// Core timers stand still while the Mac sleeps: re-read the wall clock this often.
const RECHECK_S: f64 = 60.0;

struct Countdown {
    label: String,
    /// The user gave the label.
    named: bool,
    id: TimerId,
    serial: u64,
    /// Clock::unix time.
    end: f64,
}
#[derive(Default)]
struct Timers {
    running: Vec<Countdown>,
    serial: u64,
    /// Clock::unix time the running stopwatch started.
    watch: Option<f64>,
}

fn spoken(seconds: f64) -> String {
    let s = seconds.round().max(0.0) as u64;
    let parts: Vec<String> = [(s / 3600, "hour"), (s % 3600 / 60, "minute"), (s % 60, "second")]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, unit)| format!("{n} {unit}{}", if n == 1 { "" } else { "s" }))
        .collect();
    if parts.is_empty() { "0 seconds".into() } else { parts.join(" ") }
}

/// Running timers a spoken label can mean: exact, then part of the name, then close.
fn matching<'a>(running: &'a [Countdown], label: &str) -> Vec<&'a str> {
    let all: Vec<&str> = running.iter().map(|c| c.label.as_str()).collect();
    if label.is_empty() {
        return all;
    }
    if let Some(exact) = all.iter().find(|k| **k == label) {
        return vec![exact];
    }
    let part: Vec<&str> = all.iter().copied().filter(|k| k.contains(label) || label.contains(k)).collect();
    if part.is_empty() { close_matches(label, &all, 3, 0.6) } else { part }
}

/// "pasta timer" and "pasta" are the same timer; a bare "timer" is the unnamed one.
fn clean_label(raw: &str) -> String {
    let low = raw.to_lowercase();
    let low = low.trim();
    for suffix in ["timers", "timer"] {
        if let Some(rest) = low.strip_suffix(suffix)
            && !rest.ends_with(|c: char| c.is_alphanumeric() || c == '_')
        {
            return rest.trim().to_owned();
        }
    }
    low.to_owned()
}

/// Arms the next look at one countdown, or rings when its time has come.
fn tick(state: Arc<Mutex<Timers>>, ctx: ToolCtx, serial: u64) {
    let done = {
        let mut timers = state.lock();
        let Some(i) = timers.running.iter().position(|c| c.serial == serial) else {
            return; // cancelled: stay silent
        };
        let left = timers.running[i].end - ctx.core.clock.unix();
        // 10 ms absorbs rounding and small clock corrections
        if left > 0.01 {
            let (state, later) = (state.clone(), ctx.clone());
            let again = move || tick(state, later, serial);
            timers.running[i].id = ctx.core.timers.after(left.min(RECHECK_S), Box::new(again));
            return;
        }
        timers.running.remove(i)
    };
    let name = done.label;
    ctx.toast(&format!("Time's up: {name}"), Level::Info);
    let said = if done.named {
        format!("The {name} timer is finished.")
    } else {
        "The timer is finished.".to_owned()
    };
    ctx.say(&said, &format!("timer:{name}"));
}

fn timer(state: &Arc<Mutex<Timers>>, args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action =
        args.choice("action", &["start", "cancel", "status", "stopwatch_start", "stopwatch_stop"], "")?;
    let label = clean_label(&args.str("label"));
    let clock = &ctx.core.clock;
    match action.as_str() {
        "start" => {
            let seconds = args.num("seconds", 0.0)?;
            if !(1.0..=86400.0).contains(&seconds) {
                bail!("A timer needs a length between one second and 24 hours.");
            }
            let base = if label.is_empty() { "timer" } else { &label };
            let (end, mut timers) = (clock.unix() + seconds, state.lock());
            let (mut key, mut n) = (base.to_owned(), 2);
            while timers.running.iter().any(|c| c.label == key) {
                (key, n) = (format!("{base} {n}"), n + 1);
            }
            timers.serial += 1;
            let serial = timers.serial;
            let named = !label.is_empty();
            timers.running.push(Countdown { label: key.clone(), named, id: 0, serial, end });
            drop(timers);
            tick(state.clone(), ctx.clone(), serial);
            Ok(format!("Started '{key}' for {}.", spoken(seconds)))
        }
        "cancel" => {
            let every = label == "all" || args.bool("all", false);
            let (keys, gone) = {
                let mut timers = state.lock();
                let keys: Vec<String> = matching(&timers.running, if every { "" } else { &label })
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
                if keys.is_empty() {
                    return Ok("No such timer is running.".into());
                }
                if keys.len() > 1 && !every {
                    return Ok(format!("Several are running: {}. Which one?", keys.join(", ")));
                }
                let mut gone = vec![];
                timers.running.retain(|c| {
                    let hit = keys.contains(&c.label);
                    if hit {
                        gone.push(c.id);
                    }
                    !hit
                });
                (keys, gone)
            };
            gone.into_iter().for_each(|id| ctx.core.timers.cancel(id));
            Ok(match keys.len() {
                1 => "Cancelled.".into(),
                n => format!("Cancelled {n} timers."),
            })
        }
        "status" => {
            let now = clock.unix();
            let timers = state.lock();
            let mut lines: Vec<String> =
                timers.running.iter().map(|c| format!("{}: {} left", c.label, spoken(c.end - now))).collect();
            if let Some(start) = timers.watch {
                lines.push(format!("stopwatch: {}", spoken(now - start)));
            }
            if lines.is_empty() {
                return Ok("No timers are running.".into());
            }
            Ok(lines.join("; "))
        }
        "stopwatch_start" => {
            let now = clock.unix();
            state.lock().watch = Some(now);
            Ok("Stopwatch started.".into())
        }
        _ => {
            let now = clock.unix();
            Ok(match state.lock().watch.take() {
                Some(start) => format!("Stopped at {}.", spoken(now - start)),
                None => "The stopwatch is not running.".into(),
            })
        }
    }
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;
