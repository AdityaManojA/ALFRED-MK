//! Stored tasks: one JSON file, one armed timer, no tick.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Weak};

use alfred_core::bus::Level;
use alfred_core::confirm::Confirm;
use alfred_core::platform::Platform;
use alfred_core::services::{Prompt, Scheduler};
use alfred_core::store::JsonExt;
use alfred_core::text::{head, iso, parse_iso};
use alfred_core::time::TimerSlot;
use alfred_core::tool::plain;
use alfred_core::{Boot, Core, Event, Lifecycle, Res, Services, Value, bail, json};
use chrono::{Duration, NaiveDate, NaiveDateTime};
use parking_lot::Mutex;

const GRACE_S: i64 = 3600; // a task missed by more than this is marked missed, not spoken
const JOB_RETRY_S: f64 = 30.0; // a due job waits for the link; it is asked again this often
const RECHECK_S: f64 = 300.0; // timers stand still while the Mac sleeps: re-read the wall clock

pub(crate) fn due(task: &Value) -> Option<NaiveDateTime> {
    parse_iso(task.s("trigger_time"))
}

pub(crate) fn message(task: &Value) -> String {
    match &task["payload"] {
        Value::Object(p) => p.get("message").map(plain).unwrap_or_default(),
        other => plain(other),
    }
}

/// Every read-modify-write of the ledger.
fn edit<R>(core: &Core, f: impl FnOnce(&mut Vec<Value>) -> R) -> Res<R> {
    let path = core.paths.data_file("schedule.json");
    core.store.change_file(&path, json!([]), 2, "", |d| f(d.arr()))
}

fn load(core: &Core) -> Res<Vec<Value>> {
    let path = core.paths.data_file("schedule.json");
    let mut rows = core.store.load_file(&path, json!([]))?;
    let mut rows = std::mem::take(rows.arr());
    rows.retain(Value::is_object);
    rows.sort_by(|a, b| a.s("trigger_time").cmp(b.s("trigger_time")));
    Ok(rows)
}

fn is_job(task: &Value) -> bool {
    task.s("action_type") == "job"
}

fn pending(rows: &[Value]) -> impl Iterator<Item = &Value> {
    rows.iter().filter(|t| t.s("status") == "pending")
}

pub(crate) struct TaskScheduler {
    me: Weak<TaskScheduler>,
    core: Arc<Core>,
    services: Arc<Services>,
    platform: Arc<dyn Platform>,
    confirm: Arc<Confirm>,
    slot: TimerSlot,
    /// Held while arming, so a stale read cannot replace a newer timer. True between start and stop.
    running: Mutex<bool>,
    published: Mutex<Option<(usize, String)>>,
}

impl TaskScheduler {
    pub(crate) fn new(boot: &Boot) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            core: boot.core.clone(),
            services: boot.services.clone(),
            platform: boot.platform.clone(),
            confirm: boot.confirm.clone(),
            slot: TimerSlot::new(boot.core.timers.clone()),
            running: Mutex::new(false),
            published: Mutex::new(None),
        })
    }

    /// Exactly one timer, for the earliest pending task.
    fn arm(&self, retry: bool) {
        let rows = {
            let running = self.running.lock();
            let rows = load(&self.core);
            if *running {
                let now = self.core.clock.now();
                let next = match &rows {
                    Ok(rows) => {
                        let wait = |t: &Value| {
                            let us = (due(t)? - now).num_microseconds().unwrap_or(i64::MAX);
                            let late = if is_job(t) { JOB_RETRY_S } else { 0.0 };
                            Some(if us > 0 { (us as f64 / 1e6).min(RECHECK_S) } else { late })
                        };
                        pending(rows).filter_map(wait).min_by(f64::total_cmp)
                    }
                    Err(_) => Some(RECHECK_S),
                };
                // a ledger that cannot be written stays due: do not spin on it
                match next.map(|s| if retry { RECHECK_S } else { s }) {
                    Some(secs) => {
                        let me = self.me.clone();
                        self.slot.arm(secs, move || {
                            if let Some(me) = me.upgrade() {
                                me.fire_soon();
                            }
                        });
                    }
                    None => self.slot.clear(),
                }
            }
            rows
        };
        match rows {
            Ok(rows) => self.publish(&rows),
            Err(e) => log::error!("scheduler could not read its ledger: {e}"),
        }
    }

    fn publish(&self, rows: &[Value]) {
        let first = pending(rows).next();
        let text = first.map_or_else(String::new, |t| match due(t) {
            Some(d) => {
                let said = message(t);
                let said = if said.is_empty() { t.s("name") } else { &said };
                format!("{said} at {}", d.format("%H:%M"))
            }
            None => t.s("name").to_owned(),
        });
        let now = (pending(rows).count(), text);
        {
            let mut last = self.published.lock();
            if last.as_ref() == Some(&now) {
                return;
            }
            *last = Some(now.clone());
        }
        self.core.bus.publish(Event::RemindersChanged { count: now.0, next_text: now.1 });
    }

    fn fire_soon(self: Arc<Self>) {
        let workers = self.core.workers.clone();
        workers.spawn("scheduler", Box::new(move || self.fire()));
    }

    fn fire(&self) {
        if !*self.running.lock() {
            return;
        }
        let now = self.core.clock.now();
        let offline = self.services.session.get().is_some_and(|s| s.is_offline());
        let mut fired: Vec<(Value, NaiveDateTime)> = vec![];
        let written = edit(&self.core, |rows| {
            for t in rows.iter_mut() {
                if t.s("status") != "pending" {
                    continue;
                }
                let Some(mut at) = due(t) else {
                    t["status"] = "failed".into();
                    t["error"] = "Invalid trigger time.".into();
                    continue;
                };
                if at > now {
                    continue;
                }
                let on_time = now - at <= Duration::seconds(GRACE_S);
                if on_time && offline && is_job(t) {
                    continue; // it stays due until he is connected
                }
                if on_time || is_job(t) {
                    fired.push((t.clone(), at));
                }
                if t.s("recurrence") == "daily" {
                    while at <= now {
                        let Some(next) = at.checked_add_signed(Duration::days(1)) else { break };
                        at = next;
                    }
                    t["trigger_time"] = iso(at).into();
                    t["warned"] = false.into();
                    t["acknowledged"] = false.into();
                } else {
                    t["status"] = if on_time { "done" } else { "missed" }.into();
                }
            }
        });
        if let Err(e) = &written {
            log::error!("scheduler pass failed: {e}");
        }
        for (task, at) in fired {
            // one failing reminder must not silence the ones after it
            if catch_unwind(AssertUnwindSafe(|| self.run(&task, at, now))).is_err() {
                log::error!("scheduled task {} failed", task.s("id"));
            }
        }
        self.arm(written.is_err());
    }

    fn say(&self, text: &str, key: &str) {
        self.send(Prompt::announce(text).ttl(600.0), key);
    }
    fn send(&self, prompt: Prompt, key: &str) {
        let text = prompt.text.clone();
        match self.services.session.get() {
            Some(s) => s.say(prompt.key(key)),
            None => self.core.bus.toast(text, Level::Info),
        }
    }

    fn run(&self, task: &Value, at: NaiveDateTime, now: NaiveDateTime) {
        if task.s("action_type") == "macro" {
            return self.run_macro(task);
        }
        let mut text = message(task);
        if text.is_empty() {
            text = task.s("name").to_owned();
        }
        let (job, left) = (is_job(task), GRACE_S - (now - at).num_seconds());
        let missed = job && now - at > Duration::seconds(GRACE_S);
        let title = match (missed, job) {
            (true, _) => "Missed job",
            (_, true) => "Scheduled job",
            _ => "Reminder",
        };
        let said = if missed {
            format!("I missed the {} job: {text}", at.format("%H:%M"))
        } else if now - at > Duration::seconds(120) {
            format!("Missed {} from {}: {text}", title.to_lowercase(), at.format("%H:%M"))
        } else {
            format!("{title}: {text}")
        };
        if job && !missed {
            // The model does the work with its tools; what is risky still waits for Yes on screen.
            let prompt = Prompt::tagged("SCHEDULED_JOB", said).tools_allowed();
            self.send(prompt.ttl(left.max(600) as f64), task.s("id"));
        } else {
            self.say(&said, task.s("id"));
        }
        let platform = self.platform.clone();
        self.core.workers.spawn(
            "notify",
            Box::new(move || {
                if let Err(e) = platform.notify(title, &text) {
                    log::debug!("notify failed: {e}");
                }
            }),
        );
    }

    /// A macro types into another app: it runs only after a click on Yes.
    fn run_macro(&self, task: &Value) {
        let p = &task["payload"];
        let mut target = plain(&p["target_tab"]);
        if target.is_empty() {
            target = plain(&p["target_app"]);
        }
        let text = p["paste_text"].as_str().unwrap_or("").to_owned();
        let hit_run = !matches!(p.get("hit_run"), Some(Value::Bool(false) | Value::Null));
        let id = task.s("id").to_owned();
        let name = if target.is_empty() { "an app".to_owned() } else { target.clone() };

        let (core, platform, task_id, detail) =
            (self.core.clone(), self.platform.clone(), id.clone(), head(&text, 300).to_owned());
        let run = move || {
            if target.is_empty() || text.is_empty() {
                bail!("{}", fail(&core, &task_id, "The scheduled macro has no target or no text."));
            }
            if let Err(e) = core.config.may_act() {
                return Ok(fail(&core, &task_id, &e.say));
            }
            if !platform.focus_window(&target) {
                let why = format!("I could not bring {target} to the front.");
                bail!("{}", fail(&core, &task_id, &why));
            }
            platform.paste_text(&text)?;
            if hit_run {
                platform.press("enter")?;
            }
            Ok(format!("Pasted the scheduled text into {target}."))
        };
        let answer = self.confirm.request(
            &format!("macro:{id}"),
            &format!("Run the scheduled macro in {name}"),
            &detail,
            Box::new(run),
        );
        if answer.starts_with("[CONFIRMATION_PENDING]") {
            let said = format!("The scheduled macro for {name} is due. It waits for Yes or No on screen.");
            return self.say(&said, &id);
        }
        let why = format!("The scheduled macro did not run: {answer}");
        self.say(&fail(&self.core, &id, &why), &id);
    }
}

/// Records why a task did not run. A daily one stays pending.
fn fail(core: &Core, id: &str, error: &str) -> String {
    let done = edit(core, |rows| {
        for t in rows.iter_mut().filter(|t| t.s("id") == id) {
            t["error"] = error.into();
            if t.s("recurrence") != "daily" {
                t["status"] = "failed".into();
            }
        }
    });
    if let Err(e) = done {
        log::error!("scheduler could not record a failure: {e}");
    }
    error.to_owned()
}

impl Scheduler for TaskScheduler {
    fn add(
        &self,
        name: &str,
        when: NaiveDateTime,
        recurrence: &str,
        action_type: &str,
        payload: Value,
    ) -> Res<Value> {
        if !["once", "daily"].contains(&recurrence) {
            bail!("A task repeats once or daily.");
        }
        if !["speak", "reminder", "macro", "job"].contains(&action_type) {
            bail!("Unknown task type '{action_type}'.");
        }
        let payload = match payload {
            Value::String(s) if action_type == "macro" => serde_json::from_str(&s).unwrap_or(Value::Null),
            Value::String(s) => json!({"message": s}),
            other => other,
        };
        if !payload.is_object() {
            bail!("That task has no usable details.");
        }
        let task = json!({
            "id": format!("{:032x}", rand::random::<u128>()),
            "name": if name.is_empty() { "task" } else { name },
            "trigger_time": iso(when), "recurrence": recurrence, "action_type": action_type,
            "payload": payload, "status": "pending", "warned": false, "acknowledged": false,
        });
        edit(&self.core, |rows| rows.push(task.clone()))?;
        self.arm(false);
        Ok(task)
    }

    fn cancel(&self, id_or_name: &str) -> Res<usize> {
        let want = id_or_name.trim().to_lowercase();
        if want.is_empty() {
            return Ok(0);
        }
        let count = edit(&self.core, |rows| {
            let mut count = 0;
            for t in rows.iter_mut().filter(|t| t.s("status") == "pending") {
                if t.s("id") == want
                    || t.s("name").to_lowercase().contains(&want)
                    || message(t).to_lowercase().contains(&want)
                {
                    t["status"] = "cancelled".into();
                    count += 1;
                }
            }
            count
        })?;
        if count > 0 {
            self.arm(false);
        }
        Ok(count)
    }

    fn tasks(&self, active_only: bool) -> Vec<Value> {
        let mut rows = load(&self.core).unwrap_or_else(|e| {
            log::error!("scheduler could not read its ledger: {e}");
            vec![]
        });
        if active_only {
            rows.retain(|t| t.s("status") == "pending");
        }
        rows
    }

    fn due_on(&self, day: NaiveDate) -> Vec<Value> {
        let mut rows = self.tasks(true);
        rows.retain(|t| {
            due(t).is_some_and(|d| d.date() == day || (t.s("recurrence") == "daily" && d.date() < day))
        });
        rows
    }
}

impl Lifecycle for TaskScheduler {
    fn name(&self) -> &'static str {
        "scheduler"
    }
    /// Fires what came due while the app was closed, then arms the next task.
    fn start(&self) {
        *self.running.lock() = true;
        if let Some(me) = self.me.upgrade() {
            me.fire_soon();
        }
    }
    fn stop(&self) {
        let mut running = self.running.lock();
        *running = false;
        self.slot.clear();
    }
}

#[cfg(test)]
#[path = "scheduler_tests.rs"]
mod tests;
