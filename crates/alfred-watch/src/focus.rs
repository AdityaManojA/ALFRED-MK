//! Focus sessions: one timer, drift nudges from frontmost-app callbacks; a look every LOOK_S only where those do
//! not tell enough.

use std::collections::VecDeque;
use std::sync::{Arc, LazyLock, Weak};

use alfred_core::bus::Level;
use alfred_core::platform::{Guarded, Platform};
use alfred_core::services::{Focus, FocusStatus, Prompt};
use alfred_core::store::JsonExt;
use alfred_core::text::{plural, squeeze};
use alfred_core::time::TimerSlot;
use alfred_core::{Core, Event, Services, Value, json};
use parking_lot::{Mutex, ReentrantMutex};
use regex::Regex;

const DEFAULT_MIN: i64 = 25;
const MAX_MIN: i64 = 180;
const EXTEND_MIN: i64 = 10;
// legacy 15 s was shorter than the nudge gap, so it did nothing
const SNOOZE_S: f64 = 300.0;
const NAG_S: f64 = 30.0;
const NAG_MIN_S: f64 = 10.0;
const NAG_MAX_S: f64 = 120.0;
/// Timers stand still while the machine sleeps.
const RECHECK_S: f64 = 300.0;
/// A page changes without a word from macOS, so while a browser is in front its title is read this often.
/// shortcut: where the system reports no app switches (Windows) every app is read this often, one PowerShell each
/// time; end that when the platform can report them.
const LOOK_S: f64 = 10.0;
const BROWSERS: [&str; 24] = [
    "safari",
    "google chrome",
    "brave browser",
    "microsoft edge",
    "firefox",
    "arc",
    "opera",
    "opera gx",
    "vivaldi",
    // process names, as Windows gives them
    "chrome",
    "msedge",
    "brave",
    // names in the Linux menu
    "falkon",
    "firefox web browser",
    "chromium web browser",
    "brave web browser",
    // window classes, for an app without a menu entry; the doubled ones are snaps
    "google-chrome",
    "chromium",
    "chromium-browser",
    "chromium_chromium",
    "firefox_firefox",
    "brave-browser",
    "microsoft-edge",
    "vivaldi-stable",
];
const IDLE: &str = "No focus session is running.";
const BLIND: &str = "I cannot see which app is in front here, so I only keep the time.";
const STATE: &str = "focus_state";

/// The site part of a window title ("Video - YouTube" -> "youtube"): page titles change
/// inside one tab, their last segment rarely does. On Windows and Linux the browser puts its own name after it.
fn tab_of(title: &str, named: bool) -> String {
    // Edge also adds the number of tabs and the profile, and a zero-width space in its name
    static BROWSER: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(( and \d+ more pages?)?( - [^-]+)? - microsoft\x{200b}? edge| - (google chrome|chromium|brave|opera|vivaldi|falkon)| [—-] mozilla firefox)$",
        )
        .ok()
    });
    static SEP: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\s+[-|·—–:]\s+").ok());
    let mut title = title.trim();
    if named && let Some(name) = BROWSER.as_ref().and_then(|r| r.find(title)) {
        title = &title[..name.start()];
    }
    let last = SEP.as_ref().and_then(|r| r.split(title).last());
    last.unwrap_or(title).to_lowercase()
}

/// The site of the user's list that a browser window shows, by its title: "(3) Video - YouTube". Its first part
/// must be the name; a later one may go on, as in "Ann • Instagram photos".
/// shortcut: a page that does not name its site in the title is missed, read the address if that turns up
fn distraction(title: &str, sites: &str) -> Option<String> {
    static SEP: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\s+[-|·•—–:/]\s+").ok());
    static COUNT: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^\(\d+\+?\)\s*|\s+and \d+ more pages?\b").ok()); // the second is Edge's
    static ENDS: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^(https?://)?(www\.)?|\.(com|org|net|tv|io|co|in)(/.*)?$").ok());
    let title = title.trim().to_lowercase();
    let title = COUNT.as_ref()?.replace_all(&title, "");
    let parts: Vec<&str> = SEP.as_ref()?.split(&title).collect();
    sites.split(',').map(str::trim).find_map(|site| {
        let name = ENDS.as_ref()?.replace_all(&site.to_lowercase(), "").into_owned();
        let on = |(i, part): (usize, &&str)| {
            *part == name
                || i > 0 && name.len() > 1 && part.starts_with(&format!("{name} "))
                || name == "reddit" && part.starts_with("r/")
        };
        (!name.is_empty() && parts.iter().enumerate().any(on)).then(|| site.to_owned())
    })
}

fn is_self(app: &str) -> bool {
    let a = app.to_lowercase();
    a.contains("alfred") || a.starts_with("python")
}

/// Nothing in front, or a part of Windows or Plasma that is no app: the lock screen, Start, search, the panel. By
/// their exact names, since the Mac has an app called IDLE.
fn no_app(app: &str) -> bool {
    matches!(
        app,
        "" | "Idle"
            | "LockApp"
            | "SearchHost"
            | "SearchApp"
            | "StartMenuExperienceHost"
            | "ShellExperienceHost"
            | "Plasma"
            | "plasmashell"
            | "org.kde.plasmashell"
            | "KRunner"
            | "krunner"
            | "org.kde.krunner"
            | "kscreenlocker_greet"
    )
}

fn minutes(seconds: f64) -> i64 {
    (seconds / 60.0 - 1e-9).ceil().max(0.0) as i64
}

fn left_text(n: i64) -> String {
    plural(n, "minute")
}

#[derive(Debug, Clone)]
struct Session {
    label: String,
    planned_s: f64,
    started_at: f64,
    ends_at: f64,
    paused_left: Option<f64>,
    app: String,
    tab: String,
    lock_tab: bool,
    away_in: String,
    drifting: bool,
    drift_since: f64,
    drift_s: f64,
    drifts: i64,
    last_nudge: f64,
    snooze_until: f64,
    excused: bool,
    /// When to read what is in front again; infinite when a callback will tell.
    look_at: f64,
}

impl Session {
    fn left(&self, now: f64) -> f64 {
        self.paused_left.unwrap_or(self.ends_at - now).max(0.0)
    }
    fn end_drift(&mut self, now: f64) {
        if self.drifting {
            self.drift_s += (now - self.drift_since).max(0.0);
            self.drifting = false;
        }
    }
}

struct Inner {
    session: Option<Session>,
    /// The frontmost-app subscription, held only while a session runs.
    front: Option<Guarded>,
    harsh: bool,
    nag_s: f64,
    running: bool,
}

impl Inner {
    fn nudge_due(&self, s: &Session) -> f64 {
        if !s.drifting || s.excused {
            return f64::INFINITY;
        }
        (s.last_nudge + self.nag_s).max(s.snooze_until)
    }
}

/// State file ~/.alfred/focus_state.json keeps the legacy shape {active, task, started_at,
/// ends_at, duration_minutes}; finished sessions are added to data/focus_ledger.json.
pub(crate) struct FocusSessions {
    me: Weak<FocusSessions>,
    core: Arc<Core>,
    services: Arc<Services>,
    platform: Arc<dyn Platform>,
    /// Serialises changes, so a session copy can be edited and written back without holding
    /// `inner` across the platform, bus, store or session.
    op: ReentrantMutex<()>,
    inner: Mutex<Inner>,
    timer: TimerSlot,
    /// Front-app changes waiting for a worker, oldest first.
    inbox: Mutex<VecDeque<(String, String)>>,
    drain: Mutex<()>,
}

impl FocusSessions {
    pub(crate) fn new(core: Arc<Core>, services: Arc<Services>, platform: Arc<dyn Platform>) -> Arc<Self> {
        let timer = TimerSlot::new(core.timers.clone());
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            core,
            services,
            platform,
            op: ReentrantMutex::new(()),
            inner: Mutex::new(Inner {
                session: None,
                front: None,
                harsh: false,
                nag_s: NAG_S,
                running: false,
            }),
            timer,
            inbox: Mutex::default(),
            drain: Mutex::default(),
        })
    }

    // ---- lifecycle and the one timer ----
    /// Called at boot: picks up a session that was running when the app last closed.
    pub(crate) fn start(&self) {
        let _op = self.op.lock();
        self.inner.lock().running = true;
        if let Err(e) = self.restore() {
            log::error!("focus state could not be restored: {e}");
        }
        self.arm();
    }

    fn restore(&self) -> alfred_core::Res<()> {
        let saved = self.core.store.load(STATE, json!({}))?;
        if !saved.b("active") || self.session().is_some() {
            return Ok(());
        }
        let (now, ends, paused) = (self.now(), saved.n("ends_at"), saved.n("paused_left").max(0.0));
        if paused <= 0.0 && ends <= now {
            self.save(None);
            return Ok(());
        }
        let seconds = if paused > 0.0 { paused } else { ends - now };
        let started = Some(saved.n("started_at")).filter(|t| *t != 0.0).unwrap_or(now);
        let mut s = self.open(saved.s("task"), seconds, started);
        s.paused_left = (paused > 0.0).then_some(paused);
        let planned = saved.n("duration_minutes") * 60.0;
        if planned > 0.0 {
            s.planned_s = planned;
        }
        self.put(&s);
        self.save(Some(&s));
        Ok(())
    }

    /// Shutdown: drops the timer only, so a running session survives a restart.
    pub(crate) fn stop(&self) {
        let _op = self.op.lock();
        self.inner.lock().running = false;
        self.timer.clear();
    }

    fn arm(&self) {
        let now = self.now();
        let due = {
            let inner = self.inner.lock();
            match &inner.session {
                Some(s) if inner.running && s.paused_left.is_none() => {
                    Some(s.ends_at.min(inner.nudge_due(s)).min(s.look_at))
                }
                _ => None,
            }
        };
        let Some(due) = due else { return self.timer.clear() };
        let me = self.me.clone();
        let workers = self.core.workers.clone();
        // the floor keeps a clock that reads a hair early from re-arming for nothing
        self.timer.arm((due - now).clamp(0.01, RECHECK_S), move || {
            workers.spawn(
                "focus-tick",
                Box::new(move || {
                    if let Some(f) = me.upgrade() {
                        f.tick();
                    }
                }),
            );
        });
    }

    fn tick(&self) {
        let _op = self.op.lock();
        let now = self.now();
        if let Some(mut s) = self.session().filter(|s| s.paused_left.is_none()) {
            let nudge = self.inner.lock().nudge_due(&s);
            if now >= s.ends_at {
                self.finish(s, now);
            } else if now >= s.look_at {
                let (app, title) = self.platform.frontmost();
                self.look_later(&mut s, &app, now); // also when nothing is known to be in front
                self.put(&s);
                self.on_front(&app, &title);
            } else if now >= nudge {
                self.nudge(&mut s, now);
            }
        }
        self.arm();
    }

    // ---- helpers (op held) ----
    fn now(&self) -> f64 {
        self.core.clock.unix()
    }

    fn session(&self) -> Option<Session> {
        self.inner.lock().session.clone()
    }

    fn put(&self, s: &Session) {
        self.inner.lock().session = Some(s.clone());
    }

    fn say(&self, text: String, key: &str, ttl_s: f64) {
        match self.services.session.get() {
            Some(session) => session.say(Prompt::announce(text).key(key).ttl(ttl_s)),
            None => self.core.bus.toast(text, Level::Info),
        }
    }

    fn save(&self, s: Option<&Session>) {
        let now = self.now();
        let mut state = json!({"active": false});
        let mut event =
            Event::FocusChanged { active: false, label: String::new(), ends_at: 0.0, paused: false };
        if let Some(s) = s {
            let ends_at = now + s.left(now);
            state = json!({"active": true, "task": s.label, "started_at": s.started_at, "ends_at": ends_at,
                "duration_minutes": (s.planned_s / 60.0).round_ties_even() as i64});
            // not in the legacy shape: lets a paused session come back paused after a restart
            if let Some(left) = s.paused_left {
                state["paused_left"] = json!(left);
            }
            event = Event::FocusChanged {
                active: true,
                label: s.label.clone(),
                ends_at,
                paused: s.paused_left.is_some(),
            };
        }
        if let Err(e) = self.core.store.change(STATE, json!({}), "", |d| *d = state) {
            log::error!("focus state could not be written: {e}");
        }
        self.core.bus.publish(event);
    }

    /// A new session, with the front-app subscription in place.
    fn open(&self, label: &str, seconds: f64, started_at: f64) -> Session {
        if self.inner.lock().front.is_none() {
            let me = self.me.clone();
            let guard = self.platform.on_frontmost_changed(Arc::new(move |app, title| {
                if let Some(f) = me.upgrade() {
                    f.front_changed(app, title);
                }
            }));
            self.inner.lock().front = Some(guard);
        }
        // also covers a session that begins in Alfred's own window or comes back after a restart
        let look_at = if self.untold() { self.now() + LOOK_S } else { f64::INFINITY };
        Session {
            label: label.to_owned(),
            planned_s: seconds,
            started_at,
            ends_at: self.now() + seconds,
            paused_left: None,
            app: String::new(),
            tab: String::new(),
            lock_tab: false,
            away_in: String::new(),
            drifting: false,
            drift_since: 0.0,
            drift_s: 0.0,
            drifts: 0,
            last_nudge: -1e9,
            snooze_until: 0.0,
            excused: false,
            look_at,
        }
    }

    fn close(&self) {
        let front = {
            let mut inner = self.inner.lock();
            inner.session = None;
            inner.front.take()
        };
        drop(front); // unsubscribes; calls into the platform, so not under the lock
        self.save(None);
    }

    fn nudge(&self, s: &mut Session, now: f64) {
        s.last_nudge = now;
        self.put(s);
        let (harsh, nag_s) = {
            let inner = self.inner.lock();
            (inner.harsh, inner.nag_s)
        };
        let left = left_text(minutes(s.left(now)));
        let text = if harsh {
            let job = if s.label.is_empty() { "the job" } else { &s.label };
            format!("{} is not {job}. Back to work, {left} left.", s.away_in)
        } else {
            let on = if s.label.is_empty() { String::new() } else { format!(" on {}", s.label) };
            format!("You have drifted to {}. {left} of focus{on} remain.", s.away_in)
        };
        self.say(text, "focus_nudge", nag_s);
    }

    fn finish(&self, mut s: Session, now: f64) {
        s.end_drift(now);
        let (planned, drifts) = (s.planned_s as i64, s.drifts);
        let on_target = (planned - s.drift_s as i64).max(0);
        // no app was ever seen, so nothing is known about drifts
        let unseen = self.linux() && s.app.is_empty();
        let day = self.core.clock.now().format("%Y-%m-%d").to_string();
        self.close();
        let ledger = self.core.paths.data_file("focus_ledger.json");
        let streak = self.core.store.change_file(&ledger, json!({}), 2, "", |d| {
            let int = |v: &Value, key: &str| v.n(key) as i64;
            // saturating: the file may be hand-edited or damaged
            let streak = match int(d, "clean_streak") {
                _ if drifts > 0 => 0,
                before if unseen => before,
                before => before.saturating_add(1),
            };
            d["clean_streak"] = json!(streak);
            d["best_clean_streak"] = json!(int(d, "best_clean_streak").max(streak));
            for (key, add) in [
                ("total_sessions", 1),
                ("total_planned_seconds", planned),
                ("total_on_target_seconds", on_target),
                ("total_drift_count", drifts),
            ] {
                d[key] = json!(int(d, key).saturating_add(add));
            }
            d["daily_buckets"].obj();
            let bucket = &mut d["daily_buckets"][&day];
            if !bucket.is_object() {
                *bucket = json!({"sessions": 0, "on_target_s": 0, "drift_count": 0});
            }
            for (key, add) in [("sessions", 1), ("on_target_s", on_target), ("drift_count", drifts)] {
                bucket[key] = json!(int(bucket, key).saturating_add(add));
            }
            streak
        });
        let streak = streak.unwrap_or_else(|e| {
            log::error!("focus ledger could not be written: {e}");
            0
        });
        let on = if s.label.is_empty() { String::new() } else { format!(" on {}", s.label) };
        let length = left_text((planned as f64 / 60.0).round_ties_even() as i64);
        if unseen {
            return self.say(format!("The focus session{on} is over: {length}."), "focus_end", 600.0);
        }
        let mut text = format!(
            "The focus session{on} is over: {length}, {} on target, {}.",
            (on_target as f64 / 60.0).round_ties_even() as i64,
            plural(drifts, "drift"),
        );
        if streak > 0 {
            text += &format!(" Clean streak: {streak}.");
        }
        self.say(text, "focus_end", 600.0);
    }

    /// Platform callback, any thread: queue and return at once.
    fn front_changed(&self, app: &str, title: &str) {
        self.inbox.lock().push_back((app.to_owned(), title.to_owned()));
        let me = self.me.clone();
        self.core.workers.spawn(
            "focus-front",
            Box::new(move || {
                let Some(f) = me.upgrade() else { return };
                let _order = f.drain.lock();
                let next = f.inbox.lock().pop_front();
                if let Some((app, title)) = next {
                    f.on_front(&app, &title);
                }
            }),
        );
    }

    /// This system does not say when another app comes to the front.
    fn untold(&self) -> bool {
        self.inner.lock().front.as_ref().is_some_and(|g| g.undo.is_none())
    }

    fn linux(&self) -> bool {
        self.platform.name() == "linux"
    }

    /// A Linux desktop that neither says which app is in front nor tells when that changes.
    fn blind(&self, app: &str) -> bool {
        self.linux() && app.is_empty() && self.untold()
    }

    /// The browser adds its own name to the window title.
    fn named(&self) -> bool {
        self.linux() || self.untold()
    }

    /// A tab that the user locked on is watched for what it is, not for what it says.
    fn reads_titles(&self, s: &Session, app: &str) -> bool {
        BROWSERS.contains(&app.to_lowercase().as_str())
            && !s.lock_tab
            && !self.core.config.str("distracting_sites").is_empty()
    }

    fn look_later(&self, s: &mut Session, app: &str, now: f64) {
        let look = self.reads_titles(s, app) || self.untold();
        s.look_at = if look { now + LOOK_S } else { f64::INFINITY };
    }

    /// An unknown app and Alfred's own window count as on target.
    fn on_front(&self, app: &str, title: &str) {
        let _op = self.op.lock();
        let now = self.now();
        let Some(mut s) = self.session().filter(|s| s.paused_left.is_none()) else { return };
        if no_app(app) {
            return;
        }
        self.look_later(&mut s, app, now);
        let site = if self.reads_titles(&s, app) {
            distraction(title, &self.core.config.str("distracting_sites"))
        } else {
            None
        };
        let mut locked = false;
        let on = if is_self(app) {
            true
        } else if s.app.is_empty() {
            // deferred lock: the first real app is the target
            s.app = app.to_owned();
            s.tab = if s.lock_tab { tab_of(title, self.named()) } else { String::new() };
            locked = true;
            true
        } else {
            site.is_none()
                && app.to_lowercase() == s.app.to_lowercase()
                && (s.tab.is_empty() || tab_of(title, self.named()) == s.tab)
        };
        if on {
            s.end_drift(now);
            s.excused = false;
            self.put(&s);
            if locked {
                self.say(format!("Focus is locked on {app}."), "focus_lock", 60.0);
            }
        } else {
            s.away_in = site.unwrap_or_else(|| app.to_owned());
            if !s.drifting {
                (s.drifting, s.drift_since) = (true, now);
                s.drifts += 1;
            }
            self.put(&s);
            if now >= self.inner.lock().nudge_due(&s) {
                self.nudge(&mut s, now);
            }
        }
        self.arm();
    }

    // ---- commands (each returns a sentence) ----
    fn command(&self, f: impl FnOnce(&mut Session, f64) -> String) -> String {
        let _op = self.op.lock();
        let Some(mut s) = self.session() else { return IDLE.into() };
        let out = f(&mut s, self.now());
        self.arm();
        out
    }

    pub(crate) fn begin(&self, mins: i64, label: &str, lock_tab: bool) -> String {
        let mins = if mins > 0 { mins.min(MAX_MIN) } else { DEFAULT_MIN };
        let label = squeeze(label);
        let _op = self.op.lock();
        if self.session().is_some() {
            return format!("A focus session is already running. {}", self.describe());
        }
        let mut s = self.open(&label, mins as f64 * 60.0, self.now());
        s.lock_tab = lock_tab;
        let (app, title) = self.platform.frontmost();
        let blind = self.blind(&app);
        if !no_app(&app) && !is_self(&app) {
            s.tab = if lock_tab { tab_of(&title, self.named()) } else { String::new() };
            let now = self.now();
            self.look_later(&mut s, &app, now);
            s.app = app;
        }
        self.put(&s);
        self.save(Some(&s));
        self.arm();
        let on = if label.is_empty() { String::new() } else { format!(" on {label}") };
        let target = if blind {
            BLIND.to_owned()
        } else if s.app.is_empty() {
            "I will lock on the next app you switch to.".to_owned()
        } else {
            format!("Locked on {}.", s.app)
        };
        format!("Focus session started: {}{on}. {target}", left_text(mins))
    }

    pub(crate) fn lock_here(&self) -> String {
        self.command(|s, now| {
            let (app, title) = self.platform.frontmost();
            if self.blind(&app) {
                return BLIND.into();
            }
            if no_app(&app) || is_self(&app) {
                return "Switch to the window you want to stay in and ask again.".into();
            }
            s.end_drift(now);
            (s.lock_tab, s.tab) = (true, tab_of(&title, self.named()));
            s.app = app;
            self.put(s);
            format!("Locked on {}, this tab.", s.app)
        })
    }

    pub(crate) fn pause(&self) -> String {
        self.command(|s, now| {
            if s.paused_left.is_none() {
                s.end_drift(now);
                s.paused_left = Some(s.left(now));
                self.put(s);
                self.save(Some(s));
            }
            format!("Focus paused with {} left.", left_text(minutes(s.left(now))))
        })
    }

    pub(crate) fn resume(&self) -> String {
        self.command(|s, now| {
            if let Some(left) = s.paused_left.take() {
                s.ends_at = now + left;
                self.put(s);
                self.save(Some(s));
                // app switches were not followed while paused
                let (app, title) = self.platform.frontmost();
                self.on_front(&app, &title);
            }
            format!("Focus resumed. {} left.", left_text(minutes(s.left(now))))
        })
    }

    pub(crate) fn extend(&self, mins: i64) -> String {
        self.command(|s, now| {
            let asked = if mins > 0 { mins } else { EXTEND_MIN };
            let add = (asked as f64 * 60.0).min((MAX_MIN as f64 * 60.0 - s.left(now)).max(0.0));
            s.planned_s += add;
            match &mut s.paused_left {
                Some(left) => *left += add,
                None => s.ends_at += add,
            }
            self.put(s);
            self.save(Some(s));
            let added = left_text((add / 60.0).round_ties_even() as i64);
            format!("Added {added}. {} left.", left_text(minutes(s.left(now))))
        })
    }

    /// Ends the session early. An abandoned session is not written to the ledger.
    pub(crate) fn end(&self) -> String {
        self.command(|s, now| {
            let left = left_text(minutes(s.left(now)));
            self.close();
            format!("Focus session stopped with {left} left.")
        })
    }

    pub(crate) fn snooze(&self, seconds: f64) -> String {
        let seconds = if seconds > 0.0 { seconds } else { SNOOZE_S };
        self.command(|s, now| {
            s.snooze_until = now + seconds;
            self.put(s);
            if seconds >= 60.0 {
                format!("No nudges for {}.", left_text((seconds / 60.0).round_ties_even() as i64))
            } else {
                format!("No nudges for {seconds:.0} seconds.")
            }
        })
    }

    pub(crate) fn excuse(&self, reason: &str) -> String {
        self.command(|s, _| {
            s.excused = true; // cleared when the user is back on target
            self.put(s);
            let from = if reason.is_empty() { String::new() } else { format!(" from {reason}") };
            format!("Noted. No nudges until you are back{from}.")
        })
    }

    pub(crate) fn set_tone(&self, harsh: bool) -> String {
        self.inner.lock().harsh = harsh;
        if harsh { "Nudges will be blunt." } else { "Nudges will be gentle." }.into()
    }

    pub(crate) fn set_nag(&self, seconds: f64) -> String {
        let _op = self.op.lock();
        let nag = if seconds == 0.0 { NAG_S } else { seconds.clamp(NAG_MIN_S, NAG_MAX_S) };
        self.inner.lock().nag_s = nag;
        self.arm();
        format!("I will nudge at most every {nag:.0} seconds.")
    }

    // ---- queries ----
    pub(crate) fn describe(&self) -> String {
        let now = self.now();
        let Some(s) = self.session() else { return IDLE.into() };
        let on = if s.label.is_empty() { String::new() } else { format!(" on {}", s.label) };
        let paused = if s.paused_left.is_some() { ", paused" } else { "" };
        let left = left_text(minutes(s.left(now)));
        if self.linux() && s.app.is_empty() {
            return format!("{left} left{on}{paused}."); // no app was seen, so no drift either
        }
        format!("{left} left{on}{paused}. {} so far.", plural(s.drifts, "drift"))
    }
}

impl Focus for FocusSessions {
    fn status(&self) -> FocusStatus {
        let now = self.now();
        match self.session() {
            Some(s) => FocusStatus {
                active: true,
                minutes_left: minutes(s.left(now)),
                paused: s.paused_left.is_some(),
                label: s.label,
            },
            None => FocusStatus::default(),
        }
    }
}

#[cfg(test)]
#[path = "focus_tests.rs"]
mod tests;
