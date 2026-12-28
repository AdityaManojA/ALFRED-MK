//! Unprompted speech: check-ins, the morning brief trigger and system alerts.
//! Each is off unless its config flag is on, and a disabled one arms no timer.
use std::collections::HashMap;
use std::sync::{Arc, Weak};

use alfred_core::bus::Subscription;
use alfred_core::services::Prompt;
use alfred_core::store::JsonExt;
use alfred_core::time::TimerSlot;
use alfred_core::{Core, Event, EventKind, Lifecycle, Services, State, json};
use chrono::Timelike;
use parking_lot::Mutex;

const CPU_LIMIT: f64 = 90.0;
const RAM_LIMIT: f64 = 90.0;
const TEMP_LIMIT: f64 = 85.0;
const CPU_STREAK: u32 = 3; // consecutive hot samples before a CPU alert: one spike is not news
const ALERT_QUIET_S: f64 = 10.0; // no alert right after the user spoke
const FOCUS: [&str; 3] = [
    "Ask how one of their current projects or goals is going, or offer a tip for it.",
    "Mind the time of day and their wellbeing: a break, water, sleep, something timely.",
    "Offer something interesting or useful based on what you know about them.",
];

/// CPU and RAM percent, and the temperature where psutil reports one (not on macOS).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Reading {
    pub cpu: f64,
    pub ram: f64,
    pub temp: Option<f64>,
}

pub(crate) type Sampler = Arc<dyn Fn() -> Reading + Send + Sync>;

/// One reading without waiting: CPU use is measured since the previous call (0 on the first).
pub(crate) fn system_sampler() -> impl Fn() -> Reading + Send + Sync {
    let kept: Mutex<Option<(sysinfo::System, Option<sysinfo::Components>)>> = Mutex::new(None);
    move || {
        let mut kept = kept.lock();
        if kept.is_none() {
            match sysinfo::System::new() {
                Ok(system) => {
                    // The Python app reads no temperature on macOS, and Apple's die sensors pass
                    // the limit in ordinary load.
                    let parts = (!cfg!(target_os = "macos"))
                        .then(|| sysinfo::Components::new_with_refreshed_list().ok())
                        .flatten();
                    *kept = Some((system, parts));
                }
                Err(e) => log::warn!("system readings are unavailable: {e}"),
            }
        }
        let Some((system, parts)) = kept.as_mut() else { return Reading::default() };
        system.refresh_cpu_usage();
        system.refresh_memory();
        if let Some(parts) = parts.as_mut() {
            parts.refresh(false);
        }
        let total = system.total_memory();
        // not total - available_memory(): on macOS sysinfo counts active pages as available
        let used = system.used_memory();
        Reading {
            cpu: f64::from(system.global_cpu_usage()),
            ram: if total == 0 { 0.0 } else { used as f64 * 100.0 / total as f64 },
            temp: parts
                .iter()
                .flat_map(|p| p.iter())
                .filter(|c| !cfg!(target_os = "linux") || of_the_processor(c.label()))
                .filter_map(|c| c.temperature())
                .map(f64::from)
                .reduce(f64::max),
        }
    }
}

/// Linux lists the sensors of every chip, the disk and the graphics card too; the label starts with its name.
fn of_the_processor(label: &str) -> bool {
    ["coretemp", "k10temp", "zenpower"].iter().any(|chip| label.starts_with(chip))
}

#[derive(Default)]
struct Memo {
    running: bool,
    checkin_armed: bool,
    alerts_armed: bool,
    last_checkin: Option<f64>,
    rotation: usize,
    last_alert: HashMap<&'static str, f64>,
    cpu_hot: u32,
    brief_day: String,
}

pub(crate) struct Proactive {
    me: Weak<Proactive>,
    core: Arc<Core>,
    services: Arc<Services>,
    sampler: Sampler,
    checkin: TimerSlot,
    alerts: TimerSlot,
    memo: Mutex<Memo>,
    subscription: Mutex<Option<Subscription>>,
}

impl Proactive {
    pub(crate) fn new(core: Arc<Core>, services: Arc<Services>, sampler: Sampler) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            checkin: TimerSlot::new(core.timers.clone()),
            alerts: TimerSlot::new(core.timers.clone()),
            core,
            services,
            sampler,
            memo: Mutex::default(),
            subscription: Mutex::default(),
        })
    }

    /// The 60 s sampling period, tied to the cooldown so Tunables::fast() scales it too.
    fn sample_s(&self) -> f64 {
        self.core.tunables.alert_cooldown_s / 5.0
    }
    fn awake(&self) -> bool {
        self.services.session.get().is_some_and(|s| s.is_awake())
    }
    fn may_speak(&self, quiet_s: f64) -> bool {
        self.services.session.get().is_some_and(|s| {
            s.is_awake()
                && !s.is_busy()
                && !matches!(s.state(), State::Speaking | State::Offline)
                && s.seconds_since_user() >= quiet_s
        })
    }
    fn send(&self, prompt: Prompt) {
        if let Some(s) = self.services.session.get() {
            s.say(prompt.needs_awake());
        }
    }

    fn arm_checkin(&self, memo: &mut Memo, secs: f64) {
        memo.checkin_armed = true;
        let me = self.me.clone();
        self.checkin.arm(secs, move || {
            if let Some(me) = me.upgrade() {
                me.check_in();
            }
        });
    }

    fn arm_alerts(&self, memo: &mut Memo) {
        memo.alerts_armed = true;
        let me = self.me.clone();
        self.alerts.arm(self.sample_s(), move || {
            // sampling is too slow for the timer thread
            if let Some(me) = me.upgrade() {
                let workers = me.core.workers.clone();
                workers.spawn("alerts", Box::new(move || me.watch_system()));
            }
        });
    }

    /// Arms what is enabled and not armed; cancels what was switched off.
    fn refresh(&self) {
        let checkins = self.core.config.flag("proactive_checkins");
        let alerts = self.core.config.flag("system_alerts");
        let awake = (checkins || alerts) && self.awake();
        let wait = if checkins && awake { self.checkin_wait() } else { 0.0 };
        let mut memo = self.memo.lock();
        if !memo.running {
            return;
        }
        if !checkins {
            self.checkin.clear();
            memo.checkin_armed = false;
        } else if !memo.checkin_armed && awake {
            let secs = if wait > 0.0 { wait } else { self.sample_s() };
            self.arm_checkin(&mut memo, secs);
        }
        if !alerts {
            self.alerts.clear();
            memo.alerts_armed = false;
            memo.cpu_hot = 0;
        } else if !memo.alerts_armed && awake {
            self.arm_alerts(&mut memo);
        }
    }

    /// Seconds until a check-in is allowed by the silence window and the cooldown.
    fn checkin_wait(&self) -> f64 {
        let t = &self.core.tunables;
        let quiet = self.services.session.get().map_or(0.0, |s| s.seconds_since_user());
        let mut wait = t.checkin_silence_s - quiet;
        let last = self.memo.lock().last_checkin;
        if let Some(last) = last {
            wait = wait.max(last + t.checkin_cooldown_s - self.core.clock.mono());
        }
        wait.max(0.0)
    }

    fn check_in(&self) {
        self.memo.lock().checkin_armed = false;
        if !self.core.config.flag("proactive_checkins") || !self.awake() {
            return; // refresh re-arms on the next wake or config change
        }
        let mut wait = self.checkin_wait();
        if wait <= 0.0 && self.may_speak(self.core.tunables.checkin_silence_s) {
            let rotation = {
                let mut memo = self.memo.lock();
                memo.last_checkin = Some(self.core.clock.mono());
                memo.rotation += 1;
                memo.rotation - 1
            };
            self.send(Prompt::tagged("PROACTIVE_CHECK", self.checkin_text(rotation)).key("checkin"));
            wait = self.checkin_wait();
        }
        let secs = if wait > 0.0 { wait } else { self.sample_s() };
        let mut memo = self.memo.lock();
        if memo.running {
            self.arm_checkin(&mut memo, secs);
        }
    }

    fn checkin_text(&self, rotation: usize) -> String {
        let now = self.core.clock.now();
        let period = match now.hour() {
            6..12 => "morning",
            12..18 => "afternoon",
            18..23 => "evening",
            _ => "late night",
        };
        format!(
            "The user has been quiet for a while. It is {} ({period}). {} Use the language they \
             speak, one or two sentences, no tools. Say nothing if nothing is worth saying.",
            now.format("%A %H:%M"),
            FOCUS[rotation % FOCUS.len()]
        )
    }

    fn brief_due(&self) -> Option<String> {
        if !self.core.config.flag("morning_brief_enabled") || !self.awake() {
            return None;
        }
        let today = self.core.clock.now().date().to_string();
        let mut memo = self.memo.lock();
        // asked on every idle: the file is read once a day only
        if !memo.running || memo.brief_day == today {
            return None;
        }
        memo.brief_day.clone_from(&today);
        Some(today)
    }

    fn morning_brief(&self, today: String) {
        match self.core.store.load("proactive", json!({})) {
            Ok(seen) if seen.s("brief_date") == today => return,
            Ok(_) => {}
            Err(e) => {
                log::error!("morning brief skipped: {e}");
                self.memo.lock().brief_day.clear();
                return;
            }
        }
        let text = format!(
            "This is the first wake of the day; it is {}. Greet the user, call daily_brief once \
             and tell them the result in a few short sentences.",
            self.core.clock.now().format("%H:%M")
        );
        self.send(Prompt::tagged("STARTUP_BRIEFING", text).key("morning_brief").tools_allowed().ttl(600.0));
        let saved = self.core.store.change("proactive", json!({}), "", |d| {
            d.obj().insert("brief_date".into(), today.into());
        });
        if let Err(e) = saved {
            log::error!("could not remember the morning brief: {e}");
        }
    }

    fn watch_system(&self) {
        if !self.core.config.flag("system_alerts") || !self.awake() {
            let mut memo = self.memo.lock();
            memo.alerts_armed = false;
            memo.cpu_hot = 0;
            return; // refresh re-arms on the next wake or config change
        }
        {
            // armed before sampling: a sampler that panics must not end the chain
            let mut memo = self.memo.lock();
            if memo.running && memo.alerts_armed {
                self.arm_alerts(&mut memo);
            }
        }
        self.check((self.sampler)());
    }

    fn check(&self, r: Reading) {
        let may_speak = self.may_speak(ALERT_QUIET_S);
        let now = self.core.clock.mono();
        let cooldown = self.core.tunables.alert_cooldown_s;
        let text = {
            let mut memo = self.memo.lock();
            memo.cpu_hot = if r.cpu >= CPU_LIMIT { memo.cpu_hot + 1 } else { 0 };
            let cpu_hot = memo.cpu_hot >= CPU_STREAK;
            let due: Vec<(&str, String)> = [
                ("cpu", cpu_hot.then(|| format!("Processor load is at {:.0} percent", r.cpu))),
                ("ram", (r.ram >= RAM_LIMIT).then(|| format!("Memory use is at {:.0} percent", r.ram))),
                (
                    "temp",
                    r.temp
                        .filter(|t| *t >= TEMP_LIMIT)
                        .map(|t| format!("The processor is at {t:.0} degrees")),
                ),
            ]
            .into_iter()
            .filter_map(|(k, said)| Some((k, said?)))
            .filter(|(k, _)| memo.last_alert.get(k).is_none_or(|last| now - last >= cooldown))
            .collect();
            if due.is_empty() || !may_speak {
                return;
            }
            memo.last_alert.extend(due.iter().map(|(k, _)| (*k, now)));
            due.into_iter().map(|(_, said)| said).collect::<Vec<_>>().join(". ") + "."
        };
        self.send(Prompt::tagged("SYSTEM_ALERT", text).key("system_alert"));
    }

    fn on_event(&self, event: &Event) {
        if matches!(event, Event::StateChanged { state: State::Idle })
            && let Some(today) = self.brief_due()
            && let Some(me) = self.me.upgrade()
        {
            self.core.workers.spawn("brief", Box::new(move || me.morning_brief(today)));
        }
        self.refresh();
    }
}

impl Lifecycle for Proactive {
    fn name(&self) -> &'static str {
        "proactive"
    }
    fn start(&self) {
        self.memo.lock().running = true;
        let me = self.me.clone();
        let subscription = self.core.bus.subscribe(
            &[EventKind::ConfigChanged, EventKind::StateChanged],
            Arc::new(move |e| {
                if let Some(me) = me.upgrade() {
                    me.on_event(e);
                }
            }),
        );
        *self.subscription.lock() = Some(subscription);
        self.refresh();
    }
    fn stop(&self) {
        let old = self.subscription.lock().take();
        drop(old);
        let mut memo = self.memo.lock();
        memo.running = false;
        memo.checkin_armed = false;
        memo.alerts_armed = false;
        self.checkin.clear();
        self.alerts.clear();
    }
}

#[cfg(test)]
#[path = "proactive_tests.rs"]
mod tests;
