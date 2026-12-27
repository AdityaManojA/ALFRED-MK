//! The one watch service: daily news topics and screen watches. One timer, no tick.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, LazyLock, Weak};

use alfred_core::bus::Level;
use alfred_core::services::{Ask, Capture, Memory, Prompt, Watch};
use alfred_core::store::JsonExt;
use alfred_core::text::squeeze;
use alfred_core::time::TimerSlot;
use alfred_core::{AlfredError, Core, Event, Res, Services, Value, bail, json};
use md5::{Digest, Md5};
use parking_lot::{Mutex, ReentrantMutex};
use regex::Regex;

/// First topic round after start.
const FIRST_TOPIC_S: f64 = 300.0;
const TOPIC_EVERY_S: f64 = 1800.0;
/// No topic round this soon after the user spoke.
const USER_QUIET_S: f64 = 45.0;
const MAX_SCREEN: usize = 3;
const MIN_INTERVAL_S: f64 = 30.0;
const MAX_INTERVAL_S: f64 = 3600.0;
const DEFAULT_INTERVAL_S: f64 = 60.0;
/// Failed checks in a row before a screen watch is given up.
const MAX_FAILURES: u32 = 3;
/// An unchanged screen is not shown to the model again, except every tenth time and after this long:
/// the clock in the menu bar, and icons close to it, are not compared.
const SAME_MAX: u32 = 9;
const SAME_MAX_S: f64 = 600.0;
/// What a goal says when it is about that corner: then every look asks.
const IN_THE_BAR: [&str; 4] = ["menu bar", "battery", "clock", "icon"];
/// This long without a result, a watch whose interval the user left open looks half as often, and again after
/// as long, down to SLOW_S.
const LONG_S: f64 = 3600.0;
const SLOW_S: f64 = 300.0;
/// Timers stand still while the machine sleeps.
const RECHECK_S: f64 = 300.0;

/// Legacy ran model-supplied shell commands as a watch target; those are refused. Nothing here
/// ever runs one: the refusal only keeps the reply honest.
fn is_command(goal: &str) -> bool {
    static SHELL: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)^\s*((run|execute)\s+((the|a)\s+)?((shell\s+)?command\b|['\x22`])",
            r"|(shell\s+)?command\b(\s+(?P<next>\S+))?)"
        ))
        .ok()
    });
    let Some(hit) = SHELL.as_ref().and_then(|r| r.captures(goal)) else { return false };
    // the regex crate has no lookahead: "command prompt shows Done" is not a command
    let next = hit.name("next").map_or("", |m| m.as_str()).to_lowercase();
    let next = next.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("");
    !["prompt", "line", "palette", "centre", "center"].contains(&next)
}

/// Legacy key of a topic: lower-case, non-alphanumerics to '_', 40 characters.
fn slug(topic: &str) -> String {
    let mut out = String::new();
    for c in topic.to_lowercase().trim().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.truncate(40); // all ASCII by now
    out.trim_matches('_').to_owned()
}

fn hash(title: &str) -> String {
    Md5::digest(title.as_bytes()).iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// slug(), or a hash for text with no ASCII letters or digits (Hindi, Japanese, ...).
fn key_of(text: &str) -> String {
    let key = slug(text);
    if !key.is_empty() || text.trim().is_empty() { key } else { format!("t_{}", hash(&text.to_lowercase())) }
}

fn name_of(entry: &Value, key: &str) -> String {
    let topic = entry.s("topic");
    if topic.is_empty() { key.to_owned() } else { topic.to_owned() }
}

#[derive(Clone)]
struct Screen {
    id: u64,
    goal: String,
    interval: f64,
    /// None while a check is in flight.
    due: Option<f64>,
    fails: u32,
    /// The last picture the model judged, and when.
    seen: Option<Arc<Capture>>,
    seen_at: f64,
    /// Checks since then that did not ask it.
    skipped: u32,
    slower_at: f64,
    /// The user knows that it looks less often.
    told: bool,
}

#[derive(Default)]
struct State {
    running: bool,
    /// None when there is no topic.
    topics_due: Option<f64>,
    screens: Vec<Screen>,
    last_id: u64,
}

/// Topic data lives in the memory section "monitors" ({slug: {topic, added, last_check,
/// last_hash}}); screen watches live in memory only.
pub(crate) struct Watcher {
    me: Weak<Watcher>,
    core: Arc<Core>,
    services: Arc<Services>,
    /// Makes each read-modify-write and each re-arm one step; `state` is never held across a
    /// trait call.
    op: ReentrantMutex<()>,
    state: Mutex<State>,
    timer: TimerSlot,
}

impl Watcher {
    pub(crate) fn new(core: Arc<Core>, services: Arc<Services>) -> Arc<Self> {
        let timer = TimerSlot::new(core.timers.clone());
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            core,
            services,
            op: ReentrantMutex::new(()),
            state: Mutex::default(),
            timer,
        })
    }

    // ---- lifecycle and the one timer ----
    pub(crate) fn start(&self) {
        let _op = self.op.lock();
        let any = !self.topics().unwrap_or_default().is_empty();
        let due = any.then(|| self.now() + FIRST_TOPIC_S);
        {
            let mut state = self.state.lock();
            state.running = true;
            state.topics_due = due;
        }
        self.arm();
    }

    pub(crate) fn stop(&self) {
        let _op = self.op.lock();
        {
            let mut state = self.state.lock();
            state.running = false;
            state.topics_due = None;
        }
        self.timer.clear();
    }

    fn now(&self) -> f64 {
        self.core.clock.unix()
    }

    fn arm(&self) {
        let _op = self.op.lock();
        let due = {
            let state = self.state.lock();
            let screens = state.screens.iter().filter_map(|w| w.due);
            screens.chain(state.topics_due).reduce(f64::min).filter(|_| state.running)
        };
        let Some(due) = due else { return self.timer.clear() };
        let (me, workers) = (self.me.clone(), self.core.workers.clone());
        // the floor keeps a clock that reads a hair early from re-arming for nothing
        self.timer.arm((due - self.now()).clamp(0.01, RECHECK_S), move || {
            workers.spawn(
                "watch-timer",
                Box::new(move || {
                    if let Some(w) = me.upgrade() {
                        w.fire();
                    }
                }),
            );
        });
    }

    fn fire(&self) {
        let now = self.now();
        let (topics, screens) = {
            let _op = self.op.lock();
            let mut state = self.state.lock();
            if !state.running {
                return;
            }
            let topics = state.topics_due.is_some_and(|t| t <= now);
            if topics {
                state.topics_due = Some(now + TOPIC_EVERY_S);
            }
            let due: Vec<Screen> = state
                .screens
                .iter_mut()
                .filter(|w| w.due.is_some_and(|t| t <= now))
                .map(|w| {
                    w.due = None;
                    w.clone()
                })
                .collect();
            (topics, due)
        };
        for w in screens {
            let me = self.me.clone();
            self.core.workers.spawn(
                "watch-screen",
                Box::new(move || {
                    if let Some(s) = me.upgrade() {
                        s.check_screen(w);
                    }
                }),
            );
        }
        if topics && self.quiet() {
            let me = self.me.clone();
            self.core.workers.spawn(
                "watch-news",
                Box::new(move || {
                    if let Some(s) = me.upgrade() {
                        s.check_topics();
                    }
                }),
            );
        }
        self.arm();
    }

    fn quiet(&self) -> bool {
        self.services.session.get().is_some_and(|s| !s.is_busy() && s.seconds_since_user() >= USER_QUIET_S)
    }

    fn say(&self, prompt: Prompt) {
        match self.services.session.get() {
            Some(session) => session.say(prompt),
            None => self.core.bus.toast(prompt.text, Level::Info),
        }
    }

    fn changed(&self) {
        let goals: Vec<String> = self.state.lock().screens.iter().map(|w| w.goal.clone()).collect();
        self.core.bus.publish(Event::WatchChanged { count: goals.len(), summary: goals.join("; ") });
        self.arm();
    }

    // ---- news topics ----
    fn monitors(memory: &dyn Memory) -> serde_json::Map<String, Value> {
        match memory.section("monitors", json!({})) {
            Value::Object(m) => m,
            _ => Default::default(),
        }
    }

    pub(crate) fn topics(&self) -> Res<Vec<String>> {
        let memory = self.services.memory.need()?;
        Ok(Self::monitors(&*memory).iter().map(|(key, m)| name_of(m, key)).collect())
    }

    /// Arms the topic round when there is something to check, disarms it when there is not.
    fn retime_topics(&self, any: bool) {
        let due = self.now() + FIRST_TOPIC_S;
        {
            let mut state = self.state.lock();
            state.topics_due = if any && state.running { state.topics_due.or(Some(due)) } else { None };
        }
        self.arm();
    }

    pub(crate) fn add_topic(&self, topic: &str) -> Res<String> {
        let topic = squeeze(topic);
        let key = key_of(&topic);
        if key.is_empty() {
            bail!("Which topic should I monitor?");
        }
        let _op = self.op.lock();
        let memory = self.services.memory.need()?;
        let mut monitors = Self::monitors(&*memory);
        if let Some(old) = monitors.get(&key).filter(|m| m.is_object()) {
            return Ok(format!("Already monitoring {}.", name_of(old, &topic)));
        }
        let added = self.core.clock.now().format("%Y-%m-%d").to_string();
        monitors.insert(key, json!({"topic": topic, "last_check": "", "last_hash": "", "added": added}));
        memory.set_section("monitors", Value::Object(monitors))?;
        self.retime_topics(true);
        Ok(format!("Now monitoring {topic}. I check once a day and speak up when the news changes."))
    }

    pub(crate) fn remove_topic(&self, topic: &str) -> Res<String> {
        let want = squeeze(&topic.to_lowercase());
        if want.is_empty() {
            bail!("Which topic should I stop monitoring?");
        }
        let _op = self.op.lock();
        let memory = self.services.memory.need()?;
        let mut monitors = Self::monitors(&*memory);
        let exact = Some(key_of(&want)).filter(|k| monitors.contains_key(k));
        let key = exact.or_else(|| {
            let hit = monitors.iter().find(|(_, m)| m.s("topic").to_lowercase().contains(&want));
            hit.map(|(k, _)| k.clone())
        });
        let Some((key, gone)) = key.and_then(|k| monitors.shift_remove(&k).map(|g| (k, g))) else {
            return Ok(format!("I am not monitoring {topic}."));
        };
        let any = !monitors.is_empty();
        memory.set_section("monitors", Value::Object(monitors))?;
        self.retime_topics(any);
        Ok(format!("Stopped monitoring {}.", name_of(&gone, &key)))
    }

    /// Blocking. Checks every topic not yet checked today and speaks the alerts. A failed
    /// or empty search leaves the topic for the next round; a first check never alerts.
    fn check_topics(&self) {
        let (Some(memory), Some(search)) = (self.services.memory.get(), self.services.search.get()) else {
            return;
        };
        let today = self.core.clock.now().format("%Y-%m-%d").to_string();
        let mut found = vec![];
        for (key, m) in Self::monitors(&*memory) {
            if m.is_object() && m.s("last_check") != today {
                match search.headlines(&name_of(&m, &key), 5) {
                    Ok(items) => found.push((key, items)),
                    Err(e) => log::warn!("news check failed: {e}"),
                }
            }
        }
        if found.is_empty() {
            return;
        }
        let mut alerts = vec![];
        {
            let _op = self.op.lock();
            // re-read: a topic may have been added or removed
            let mut monitors = Self::monitors(&*memory);
            for (key, items) in found {
                let Some(m) = monitors.get_mut(&key).filter(|m| m.is_object()) else { continue };
                let Some(top) = items.first() else { continue };
                let title = top.title.trim();
                if title.is_empty() {
                    continue;
                }
                m["last_check"] = json!(today);
                let (old, new) = (m.s("last_hash").to_owned(), hash(title));
                m["last_hash"] = json!(new);
                if !old.is_empty() && old != new {
                    let source = top.source.trim();
                    let tail = if source.is_empty() { ".".into() } else { format!(" ({source}).") };
                    let text = format!("News on {}: {title}{tail}", name_of(m, &key));
                    alerts.push(Prompt::announce(text).key(&format!("monitor_{key}")).ttl(3600.0));
                }
            }
            if let Err(e) = memory.set_section("monitors", Value::Object(monitors)) {
                log::error!("monitors could not be saved: {e}");
                return; // unsaved hashes would repeat the alert every round
            }
        }
        alerts.into_iter().for_each(|a| self.say(a));
    }

    // ---- screen watches ----
    /// `interval_s`: 0 when the user named none.
    pub(crate) fn watch_screen(&self, goal: &str, interval_s: f64) -> Res<String> {
        let goal = squeeze(goal);
        if goal.is_empty() {
            bail!("What should I keep an eye on?");
        }
        if is_command(&goal) {
            bail!("I do not run commands as a watch. Tell me what to look for on the screen.");
        }
        let named = interval_s != 0.0 && interval_s.is_finite();
        let interval =
            if named { interval_s.clamp(MIN_INTERVAL_S, MAX_INTERVAL_S) } else { DEFAULT_INTERVAL_S };
        let _op = self.op.lock();
        let now = self.now();
        {
            let mut state = self.state.lock();
            if state.screens.iter().any(|w| w.goal.to_lowercase() == goal.to_lowercase()) {
                return Ok(format!("I am already watching for: {goal}."));
            }
            if state.screens.len() >= MAX_SCREEN {
                bail!("I can keep {MAX_SCREEN} screen watches at most. Stop one first.");
            }
            state.last_id += 1;
            let id = state.last_id;
            state.screens.push(Screen {
                id,
                goal: goal.clone(),
                interval,
                due: Some(now + interval),
                fails: 0,
                seen: None,
                seen_at: now,
                skipped: 0,
                slower_at: if named { f64::INFINITY } else { now + LONG_S },
                told: false,
            });
        }
        self.changed();
        Ok(format!("Watching the screen for: {goal}. I look every {interval:.0} seconds."))
    }

    /// Stops the watches whose description contains name; all of them for "".
    pub(crate) fn stop_screen(&self, name: &str) -> usize {
        let want = squeeze(&name.to_lowercase());
        let _op = self.op.lock();
        let gone = {
            let mut state = self.state.lock();
            let before = state.screens.len();
            state.screens.retain(|w| !want.is_empty() && !w.goal.to_lowercase().contains(&want));
            before - state.screens.len()
        };
        if gone > 0 {
            self.changed();
        }
        gone
    }

    /// quieter = pace(2), louder = pace(0.5): scales how often the screen is checked.
    pub(crate) fn pace(&self, factor: f64) -> String {
        let _op = self.op.lock();
        let now = self.now();
        let fastest = {
            let mut state = self.state.lock();
            for w in &mut state.screens {
                w.interval = (w.interval * factor).clamp(MIN_INTERVAL_S, MAX_INTERVAL_S);
                w.slower_at = w.slower_at.max(now + LONG_S); // the user chose this pace
                let next = now + w.interval;
                w.due = w.due.map(|d| if factor < 1.0 { d.min(next) } else { next });
            }
            state.screens.iter().map(|w| w.interval).reduce(f64::min)
        };
        let Some(fastest) = fastest else { return "No screen watch is running.".into() };
        self.changed();
        format!("I now look at the screen every {fastest:.0} seconds.")
    }

    /// Blocking: one capture and one model verdict, with the picture it is about. None: nothing new to see,
    /// so nobody was asked. Err is what to say about a failed check.
    fn look(&self, w: &Screen) -> Res<Option<(Option<Value>, Capture)>> {
        let vision = self.services.vision.need()?;
        if vision.screen_off() {
            return Ok(None);
        }
        let shot = vision.screen(1)?;
        let goal = w.goal.to_lowercase();
        let may_skip = !IN_THE_BAR.iter().any(|b| goal.contains(b))
            && w.skipped < SAME_MAX
            && self.now() - w.seen_at < SAME_MAX_S;
        if let Some(seen) = w.seen.as_ref().filter(|_| may_skip)
            && seen.context == shot.context
            && vision.same(&seen.jpeg, &shot.jpeg)
        {
            return Ok(None);
        }
        let goal = &w.goal;
        let llm = self.services.llm.need()?;
        let prompt = format!(
            "You are checking a screenshot for a watch the user asked for.\nGoal: {goal}\n{}\n\
             Answer with JSON only: {{\"state\": \"waiting\" | \"reached\" | \"failed\", \"note\": \
             \"one short sentence saying what the screen shows\"}}. Use \"reached\" only when the \
             screenshot clearly shows the goal has happened, \"failed\" only when it clearly shows \
             it can no longer happen (an error, a crash, a cancelled job), otherwise \"waiting\".",
            shot.context
        );
        let answer = llm.json(&Ask::fast(prompt).part(shot.jpeg.clone(), "image/jpeg").medium_pictures());
        match llm.trouble().filter(|_| answer.is_none()) {
            Some(why) => Err(AlfredError::user(why)),
            None => Ok(Some((answer, shot))),
        }
    }

    fn check_screen(&self, w: Screen) {
        let (mut state, mut judged) = (String::new(), None);
        // a watch must never be left waiting on a dead check
        let note = match catch_unwind(AssertUnwindSafe(|| self.look(&w))) {
            Ok(Ok(None)) => {
                state = "waiting".into();
                String::new()
            }
            Ok(Ok(Some((Some(v), shot)))) if v.is_object() => {
                judged = Some(Arc::new(shot));
                state = v.s("state").to_lowercase();
                if state.is_empty() {
                    state = "waiting".into();
                }
                v.s("note").trim().to_owned()
            }
            Ok(Ok(_)) => "The check gave no answer.".into(),
            Ok(Err(e)) => e.say,
            Err(_) => "The check failed.".into(),
        };
        let op = self.op.lock();
        let mut slower = None;
        let done = {
            let now = self.now();
            let mut st = self.state.lock();
            let Some(at) = st.screens.iter().position(|x| x.id == w.id) else {
                return; // stopped while the check ran
            };
            let live = &mut st.screens[at];
            live.fails = if state.is_empty() { live.fails + 1 } else { 0 };
            let done = state == "reached" || state == "failed" || live.fails >= MAX_FAILURES;
            if done {
                st.screens.remove(at);
            } else {
                match judged {
                    Some(shot) => (live.seen, live.seen_at, live.skipped) = (Some(shot), now, 0),
                    None => live.skipped += 1,
                }
                if now >= live.slower_at && live.interval < SLOW_S {
                    live.interval = (live.interval * 2.0).min(SLOW_S);
                    live.slower_at = now + LONG_S;
                    slower = Some(live.interval).filter(|_| !std::mem::replace(&mut live.told, true));
                }
                live.due = Some(now + live.interval);
            }
            done
        };
        self.changed();
        drop(op);
        let goal = &w.goal;
        if let Some(every) = slower {
            let text = format!(
                "Still watching for: {goal}. It takes long, so I look every {every:.0} seconds now, and later less often."
            );
            self.core.bus.toast(text, Level::Info); // spoken it would cost a model turn
        }
        if !done {
            return;
        }
        let prompt = if state.is_empty() {
            Prompt::announce(format!("I stopped watching for {goal}: I could not check the screen. {note}"))
        } else {
            let text = format!("Goal: {goal}. Status: {state}. {note} This watch has ended.");
            Prompt::tagged("SCREEN MONITOR CHECK", text)
        };
        self.say(prompt.key(&format!("watch_{}", key_of(goal))).ttl(600.0));
    }
}

impl Watch for Watcher {
    fn summary(&self) -> String {
        let screens: Vec<String> = self
            .state
            .lock()
            .screens
            .iter()
            .map(|w| format!("{} (every {:.0} seconds)", w.goal, w.interval))
            .collect();
        let topics = self.topics().unwrap_or_default();
        let mut parts = vec![];
        if !screens.is_empty() {
            parts.push(format!("Watching the screen for: {}.", screens.join("; ")));
        }
        if !topics.is_empty() {
            parts.push(format!("Monitoring news on: {}.", topics.join(", ")));
        }
        if parts.is_empty() {
            return "Nothing is being watched.".into();
        }
        parts.join(" ")
    }

    fn stop_all(&self) -> usize {
        self.stop_screen("")
    }
}

#[cfg(test)]
#[path = "watcher_tests.rs"]
mod tests;
