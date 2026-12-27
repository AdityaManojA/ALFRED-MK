//! Fakes for every seam. Nothing here touches the network, a process, a device or real time.
//! Files are real, inside a temp directory that goes away with the bed.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{Duration, NaiveDate, NaiveDateTime};
use parking_lot::Mutex;
use serde_json::Value;

use crate::boot::{Boot, Core};
use crate::bus::{Bus, Event, EventKind, State};
use crate::cache::Cache;
use crate::config::Config;
use crate::confirm::Confirm;
use crate::guard::Guard;
use crate::net::{Net, Req, Resp};
use crate::paths::Paths;
use crate::platform::*;
use crate::proc::{Cmd, Proc, ProcResult};
use crate::services::*;
use crate::store::Store;
use crate::time::{Clock, Job, TimerId, Timers, Workers};
use crate::tool::{Cancel, Registry, ToolCtx, ToolResult};
use crate::{AlfredError, Res, Tunables};

// ---- time ----
struct TimeState {
    mono: f64,
    start: NaiveDateTime,
    timers: Vec<(f64, TimerId, Job)>,
}
/// Clock and Timers in one. Starts at mono 1000.0 and 2026-03-10 09:00:00 (a Tuesday).
pub struct FakeTime {
    s: Mutex<TimeState>,
    next: AtomicU64,
}
impl FakeTime {
    pub fn new() -> Arc<Self> {
        let start = NaiveDate::from_ymd_opt(2026, 3, 10).and_then(|d| d.and_hms_opt(9, 0, 0)).unwrap();
        Arc::new(Self {
            s: Mutex::new(TimeState { mono: 1000.0, start, timers: vec![] }),
            next: AtomicU64::new(1),
        })
    }
    /// Moves the wall clock without moving mono.
    pub fn set_now(&self, t: NaiveDateTime) {
        let mut s = self.s.lock();
        s.start = t - Duration::milliseconds(((s.mono - 1000.0) * 1000.0) as i64);
    }
    /// Runs every timer that comes due, in order, including those armed on the way.
    pub fn advance(&self, secs: f64) {
        let end = self.s.lock().mono + secs;
        loop {
            let job = {
                let mut s = self.s.lock();
                let due = s
                    .timers
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| t.0 <= end)
                    .min_by(|a, b| a.1.0.total_cmp(&b.1.0).then(a.1.1.cmp(&b.1.1)))
                    .map(|(i, _)| i);
                let Some(i) = due else {
                    s.mono = end;
                    return;
                };
                let (at, _, job) = s.timers.remove(i);
                s.mono = s.mono.max(at);
                job
            };
            job();
        }
    }
    pub fn armed(&self) -> usize {
        self.s.lock().timers.len()
    }
}
impl Clock for FakeTime {
    fn mono(&self) -> f64 {
        self.s.lock().mono
    }
    fn now(&self) -> NaiveDateTime {
        let s = self.s.lock();
        s.start + Duration::milliseconds(((s.mono - 1000.0) * 1000.0) as i64)
    }
    fn unix(&self) -> f64 {
        self.now().and_utc().timestamp_millis() as f64 / 1000.0
    }
    fn wait(&self, secs: f64, cancel: &Cancel) -> bool {
        self.advance(secs);
        cancel.is_set()
    }
}
impl Timers for FakeTime {
    fn after(&self, secs: f64, f: Job) -> TimerId {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut s = self.s.lock();
        let at = s.mono + secs;
        s.timers.push((at, id, f));
        id
    }
    fn cancel(&self, id: TimerId) {
        let gone: Vec<_> = self.s.lock().timers.extract_if(.., |t| t.1 == id).collect();
        drop(gone); // after the lock: a job may own a TimerSlot that cancels on drop
    }
}
/// Runs the job at once on the caller's thread.
pub struct InlineWorkers;
impl Workers for InlineWorkers {
    fn spawn(&self, _name: &str, f: Job) {
        f()
    }
}

// ---- net and processes ----
/// Unplanned URLs panic. The newest matching plan wins.
#[derive(Default)]
pub struct FakeNet {
    pub sent: Mutex<Vec<Req>>,
    plans: Mutex<Vec<(String, Res<Resp>)>>,
}
impl FakeNet {
    pub fn on_json(&self, url_part: &str, body: Value) {
        self.on_bytes(url_part, 200, body.to_string().as_bytes());
    }
    pub fn on_text(&self, url_part: &str, body: &str) {
        self.on_bytes(url_part, 200, body.as_bytes());
    }
    pub fn on_bytes(&self, url_part: &str, status: u16, body: &[u8]) {
        self.plans.lock().push((url_part.into(), Ok(Resp { status, body: body.into(), headers: vec![] })));
    }
    /// A redirect.
    pub fn on_moved(&self, url_part: &str, to: &str) {
        let headers = vec![("location".into(), to.into())];
        self.plans.lock().push((url_part.into(), Ok(Resp { status: 302, body: vec![], headers })));
    }
    pub fn on_error(&self, url_part: &str, say: &str) {
        self.plans.lock().push((url_part.into(), Err(AlfredError::user(say))));
    }
}
impl Net for FakeNet {
    fn send(&self, req: &Req) -> Res<Resp> {
        self.sent.lock().push(req.clone());
        let hit = self
            .plans
            .lock()
            .iter()
            .rev()
            .find(|(p, _)| req.url.contains(p.as_str()))
            .map(|(_, r)| r.clone());
        hit.unwrap_or_else(|| panic!("unplanned request: {} {}", req.method, req.url))
    }
}
/// Unplanned commands panic. A plan matches on its argv prefix; the newest wins.
#[derive(Default)]
pub struct FakeProc {
    pub ran: Mutex<Vec<Cmd>>,
    pub spawned: Mutex<Vec<Cmd>>,
    pub missing: Mutex<Vec<String>>,
    plans: Mutex<Vec<(Vec<String>, ProcResult)>>,
}
impl FakeProc {
    pub fn on(&self, argv_prefix: &[&str], out: &str) {
        self.on_result(argv_prefix, 0, out, "");
    }
    pub fn on_result(&self, argv_prefix: &[&str], code: i32, out: &str, err: &str) {
        let key = argv_prefix.iter().map(|s| s.to_string()).collect();
        self.plans.lock().push((key, ProcResult { code, out: out.into(), err: err.into() }));
    }
    /// argv of every run, for short assertions.
    pub fn argvs(&self) -> Vec<Vec<String>> {
        self.ran.lock().iter().map(|c| c.argv.clone()).collect()
    }
}
impl Proc for FakeProc {
    fn run(&self, cmd: &Cmd) -> ProcResult {
        self.ran.lock().push(cmd.clone());
        let hit =
            self.plans.lock().iter().rev().find(|(p, _)| cmd.argv.starts_with(p)).map(|(_, r)| r.clone());
        hit.unwrap_or_else(|| panic!("unplanned command: {:?}", cmd.argv))
    }
    fn spawn(&self, cmd: &Cmd) -> u32 {
        self.spawned.lock().push(cmd.clone());
        4242
    }
    /// The bare name, so that plans match, unless it is in `missing`.
    fn which(&self, name: &str) -> Option<String> {
        (!self.missing.lock().iter().any(|m| m == name)).then(|| name.to_owned())
    }
    fn launches(&self) -> u64 {
        (self.ran.lock().len() + self.spawned.lock().len()) as u64
    }
}

// ---- platform ----
/// Records each action as text, e.g. "hotkey mod+shift+3". `fail` makes every action an Err.
pub struct FakePlatform {
    pub calls: Mutex<Vec<String>>,
    pub fail: Mutex<Option<AlfredError>>,
    pub front: Mutex<(String, String)>,
    pub windows: Mutex<Vec<WindowInfo>>,
    pub apps: Mutex<Vec<String>>,
    pub volume: Mutex<Option<u8>>,
    pub muted_mic: Mutex<Option<bool>>,
    pub players: Mutex<Vec<(String, u8)>>,
    pub clipboard: Mutex<String>,
    pub page: Mutex<Option<Arc<dyn PageDriver>>>,
    pub ax: Mutex<Option<Arc<dyn AxDriver>>>,
    /// What permissions() answers.
    pub grants: Mutex<Vec<(Perm, Grant)>>,
    /// What reduce_motion() answers.
    pub still: Mutex<bool>,
    /// The one of the core: no key and no click goes out while it is up.
    pub ask_box: crate::AskBox,
    front_fns: Arc<Mutex<Vec<FrontFn>>>,
}
impl Default for FakePlatform {
    fn default() -> Self {
        Self {
            calls: Mutex::default(),
            fail: Mutex::default(),
            front: Mutex::new(("Finder".into(), "Desktop".into())),
            windows: Mutex::default(),
            apps: Mutex::default(),
            volume: Mutex::new(Some(50)),
            muted_mic: Mutex::new(Some(false)),
            players: Mutex::default(),
            clipboard: Mutex::default(),
            page: Mutex::default(),
            ax: Mutex::default(),
            grants: Mutex::default(),
            still: Mutex::default(),
            ask_box: Default::default(),
            front_fns: Arc::default(),
        }
    }
}
impl FakePlatform {
    fn did(&self, what: String) -> Res<()> {
        self.calls.lock().push(what);
        self.fail.lock().clone().map_or(Ok(()), Err)
    }
    fn sent(&self, what: String) -> Res<()> {
        self.ask_box.closed()?;
        self.did(what)
    }
    pub fn called(&self) -> Vec<String> {
        self.calls.lock().clone()
    }
    /// Changes the front window and tells the subscribers.
    pub fn switch_to(&self, app: &str, title: &str) {
        *self.front.lock() = (app.into(), title.into());
        let fns = self.front_fns.lock().clone();
        for f in fns {
            f(app, title)
        }
    }
}
impl Platform for FakePlatform {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn frontmost(&self) -> (String, String) {
        self.front.lock().clone()
    }
    fn on_frontmost_changed(&self, f: FrontFn) -> Guarded {
        self.front_fns.lock().push(f.clone());
        let fns = self.front_fns.clone();
        Guarded { undo: Some(Box::new(move || fns.lock().retain(|g| !Arc::ptr_eq(g, &f)))) }
    }
    fn open_app(&self, name: &str) -> Res<String> {
        self.did(format!("open_app {name}")).map(|()| name.into())
    }
    fn open_url(&self, url: &str, browser: &str) -> Res<()> {
        self.did(format!("open_url {url} {browser}").trim().into())
    }
    fn open_path(&self, path: &str) -> Res<()> {
        self.did(format!("open_path {path}"))
    }
    fn reveal(&self, path: &str) -> Res<()> {
        self.did(format!("reveal {path}"))
    }
    fn running_apps(&self) -> Vec<String> {
        self.apps.lock().clone()
    }
    fn quit_app(&self, name: &str) -> Res<()> {
        self.did(format!("quit_app {name}"))
    }
    fn kill_process(&self, pid: i32) -> Res<()> {
        self.did(format!("kill_process {pid}"))
    }
    fn can_move_windows(&self) -> bool {
        true
    }
    fn windows(&self) -> Vec<WindowInfo> {
        self.windows.lock().clone()
    }
    fn move_window(&self, id: &str, x: i32, y: i32, w: i32, h: i32) -> Res<()> {
        self.did(format!("move_window {id} {x} {y} {w} {h}"))
    }
    fn window_state(&self, id: &str, s: WinState) -> Res<()> {
        self.did(format!("window_state {id} {s:?}"))
    }
    fn focus_window(&self, title: &str) -> bool {
        self.did(format!("focus_window {title}")).is_ok()
    }
    fn screen_size(&self) -> (i32, i32) {
        (1440, 900)
    }
    fn on_a_display(&self, x: f32, y: f32) -> bool {
        (0.0..1440.0).contains(&x) && (0.0..900.0).contains(&y)
    }
    fn get_volume(&self) -> Option<u8> {
        *self.volume.lock()
    }
    fn set_volume(&self, p: u8) -> Res<()> {
        *self.volume.lock() = Some(p);
        self.did(format!("set_volume {p}"))
    }
    fn set_output_muted(&self, m: bool) -> Res<()> {
        self.did(format!("set_output_muted {m}"))
    }
    fn mic_muted(&self) -> Option<bool> {
        *self.muted_mic.lock()
    }
    fn media_volumes(&self) -> Vec<(String, u8)> {
        self.players.lock().clone()
    }
    fn set_media_volume(&self, app: &str, p: u8) -> Res<()> {
        self.did(format!("set_media_volume {app} {p}"))
    }
    fn clipboard_get(&self) -> Res<String> {
        Ok(self.clipboard.lock().clone())
    }
    fn clipboard_set(&self, text: &str) -> Res<()> {
        *self.clipboard.lock() = text.into();
        self.did("clipboard_set".into())
    }
    fn paste_text(&self, text: &str) -> Res<()> {
        self.sent(format!("paste_text {text}"))
    }
    fn hotkey(&self, keys: &[&str]) -> Res<()> {
        self.sent(format!("hotkey {}", keys.join("+")))
    }
    fn press(&self, key: &str) -> Res<()> {
        self.sent(format!("press {key}"))
    }
    fn click(&self, x: i32, y: i32, b: Button, n: u8) -> Res<()> {
        self.sent(format!("click {x} {y} {b:?} {n}"))
    }
    fn move_mouse(&self, x: i32, y: i32) -> Res<()> {
        self.did(format!("move_mouse {x} {y}"))
    }
    fn scroll(&self, n: i32, h: bool) -> Res<()> {
        self.sent(format!("scroll {n} {h}"))
    }
    fn power(&self, a: Power) -> Res<()> {
        self.did(format!("power {a:?}"))
    }
    fn toggle(&self, t: Toggle) -> Res<bool> {
        self.did(format!("toggle {t:?}")).map(|()| true)
    }
    fn brightness(&self, d: i32) -> Res<()> {
        self.did(format!("brightness {d}"))
    }
    fn set_wallpaper(&self, p: &str) -> Res<()> {
        self.did(format!("set_wallpaper {p}"))
    }
    fn notify(&self, t: &str, x: &str) -> Res<()> {
        self.did(format!("notify {t}: {x}"))
    }
    fn trash(&self, p: &str) -> Res<()> {
        self.did(format!("trash {p}"))
    }
    fn set_autostart(&self, on: bool) -> Res<()> {
        self.did(format!("set_autostart {on}"))
    }
    fn set_app_icon(&self, p: &str) -> bool {
        self.did(format!("set_app_icon {p}")).is_ok()
    }
    fn permissions(&self) -> Vec<(Perm, Grant)> {
        self.grants.lock().clone()
    }
    fn reduce_motion(&self) -> bool {
        *self.still.lock()
    }
    fn ask_permission(&self, p: Perm) -> Res<()> {
        self.did(format!("ask_permission {p:?}"))
    }
    fn repair_permission(&self, p: Perm) -> Res<()> {
        self.did(format!("repair_permission {p:?}"))
    }
    fn permission_settings(&self, p: Perm) -> Res<()> {
        self.did(format!("permission_settings {p:?}"))
    }
    fn page(&self) -> Option<Arc<dyn PageDriver>> {
        self.page.lock().clone()
    }
    fn ax(&self) -> Option<Arc<dyn AxDriver>> {
        self.ax.lock().clone()
    }
}

// ---- brain and session ----
/// Replies are used in order, then None. `asked` keeps the prompts.
#[derive(Default)]
pub struct FakeLlm {
    pub trouble: Mutex<Option<String>>,
    pub answered: Mutex<Option<String>>,
    pub key: Mutex<Option<KeyCheck>>,
    pub asked: Mutex<Vec<String>>,
    pub replies: Mutex<std::collections::VecDeque<Value>>,
}
impl FakeLlm {
    pub fn reply(&self, v: impl Into<Value>) {
        self.replies.lock().push_back(v.into());
    }
    fn next(&self, prompt: &str) -> Option<Value> {
        self.asked.lock().push(prompt.into());
        self.replies.lock().pop_front()
    }
}
impl Llm for FakeLlm {
    fn text(&self, a: &Ask) -> Option<String> {
        self.next(&a.prompt).map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
    }
    fn json(&self, a: &Ask) -> Option<Value> {
        self.next(&a.prompt)
    }
    fn search(&self, q: &str, _t: f64) -> Option<String> {
        self.next(q).and_then(|v| v.as_str().map(str::to_owned))
    }
    fn trouble(&self) -> Option<String> {
        self.trouble.lock().clone()
    }
    fn answered(&self) -> Option<String> {
        self.answered.lock().clone()
    }
    fn check_key(&self, _key: &str) -> KeyCheck {
        self.key.lock().unwrap_or(KeyCheck::NoAnswer)
    }
}
pub struct FakeSession {
    pub said: Mutex<Vec<Prompt>>,
    pub actions: Mutex<Vec<String>>,
    pub now: Mutex<State>,
    pub awake: Mutex<bool>,
    /// With State::Offline: only parked.
    pub parked: Mutex<bool>,
    pub busy: Mutex<bool>,
    pub quiet_s: Mutex<f64>,
}
impl Default for FakeSession {
    fn default() -> Self {
        Self {
            said: Mutex::default(),
            actions: Mutex::default(),
            now: Mutex::new(State::Idle),
            awake: Mutex::new(true),
            parked: Mutex::default(),
            busy: Mutex::new(false),
            quiet_s: Mutex::new(1e6),
        }
    }
}
impl FakeSession {
    pub fn texts(&self) -> Vec<String> {
        self.said.lock().iter().map(|p| p.text.clone()).collect()
    }
    fn did(&self, a: String) {
        self.actions.lock().push(a.trim_end().into());
    }
}
impl SessionApi for FakeSession {
    fn say(&self, p: Prompt) {
        self.said.lock().push(p);
    }
    fn send_user_text(&self, t: &str, s: &str) {
        self.did(format!("user_text {s} {t}"));
    }
    fn send_image(&self, _j: Vec<u8>, n: &str) {
        self.did(format!("image {n}"));
    }
    fn interrupt(&self) {
        self.did("interrupt".into());
    }
    fn sleep(&self, r: &str) {
        self.did(format!("sleep {r}"));
    }
    fn wake(&self, r: &str) {
        self.did(format!("wake {r}"));
    }
    fn reconnect(&self, r: &str, fresh: bool) {
        self.did(format!("reconnect {r} {fresh}"));
    }
    fn request_shutdown(&self) {
        self.did("shutdown".into());
    }
    fn clear_chat(&self) {
        self.did("clear_chat".into());
    }
    fn state(&self) -> State {
        *self.now.lock()
    }
    fn is_offline(&self) -> bool {
        self.state() == State::Offline && !*self.parked.lock()
    }
    fn is_awake(&self) -> bool {
        *self.awake.lock()
    }
    fn is_busy(&self) -> bool {
        *self.busy.lock()
    }
    fn play(&self, pcm: Vec<i16>) {
        self.did(format!("play {}", pcm.len()));
    }
    fn seconds_since_user(&self) -> f64 {
        *self.quiet_s.lock()
    }
    fn hold_prompts(&self, s: f64) {
        self.did(format!("hold {s}"));
    }
}

// ---- the bed ----
/// A runtime handle for TestBed::install in crates without tokio of their own.
pub fn rt() -> tokio::runtime::Handle {
    static RT: std::sync::LazyLock<tokio::runtime::Runtime> = std::sync::LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap()
    });
    RT.handle().clone()
}
/// Everything a test needs. session and llm are filled; a test sets the other slots it uses.
pub struct TestBed {
    pub core: Arc<Core>,
    pub services: Arc<Services>,
    pub gate: Arc<Confirm>,
    pub registry: Registry,
    pub time: Arc<FakeTime>,
    pub net: Arc<FakeNet>,
    pub proc: Arc<FakeProc>,
    pub platform: Arc<FakePlatform>,
    pub session: Arc<FakeSession>,
    pub llm: Arc<FakeLlm>,
    pub events: Arc<Mutex<Vec<Event>>>,
    pub dir: PathBuf,
    _dir: tempfile::TempDir,
}
impl Default for TestBed {
    fn default() -> Self {
        Self::new()
    }
}
impl TestBed {
    /// Paths under a temp dir: code = the real repo root (read-only assets), data = <dir>/data,
    /// home = <dir>/home/.alfred, user = <dir>/home. A recorder subscribes to every event, so
    /// confirmations have a "window".
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let home = dir.join("home");
        std::fs::create_dir_all(home.join("Desktop")).unwrap();
        let paths = Paths::new(repo, dir.join("data"), home.join(".alfred"), home);
        let (time, net, proc) =
            (FakeTime::new(), Arc::new(FakeNet::default()), Arc::new(FakeProc::default()));
        let (bus, events) = (Bus::new(), Arc::new(Mutex::new(vec![])));
        let log = events.clone();
        bus.subscribe(EventKind::ALL, Arc::new(move |e| log.lock().push(e.clone()))).forever();
        let ask_box = crate::AskBox::default();
        let core = Arc::new(Core {
            config: Arc::new(Config::new(paths.config_file(), None)),
            store: Arc::new(Store::new(paths.clone())),
            guard: Guard::new(paths.clone()),
            paths,
            bus: bus.clone(),
            net: net.clone(),
            proc: proc.clone(),
            clock: time.clone(),
            timers: time.clone(),
            workers: Arc::new(InlineWorkers),
            cache: Cache::new(time.clone()),
            meter: Arc::default(),
            tunables: Tunables::default(),
            ask_box: ask_box.clone(),
        });
        let (session, llm) = (Arc::new(FakeSession::default()), Arc::new(FakeLlm::default()));
        let services = Arc::new(Services::default());
        services.session.set(session.clone());
        services.llm.set(llm.clone());
        let say = session.clone();
        let gate = Confirm::new(
            bus,
            time.clone(),
            Arc::new(InlineWorkers),
            core.tunables.confirm_timeout_s,
            Arc::new(move |t| say.say(Prompt::announce(t))),
        );
        Self {
            core,
            services,
            gate,
            registry: Registry::new(),
            time,
            net,
            proc,
            platform: Arc::new(FakePlatform { ask_box, ..FakePlatform::default() }),
            session,
            llm,
            events,
            dir,
            _dir: tmp,
        }
    }
    /// A bed with one crate's tools: TestBed::with(register).
    pub fn with(register: impl FnOnce(&mut Registry)) -> Self {
        let mut bed = Self::new();
        register(&mut bed.registry);
        bed
    }
    /// Runs a crate's install() against this bed and keeps its tools. Lifecycles are returned,
    /// not started.
    pub fn install(
        &mut self,
        rt: tokio::runtime::Handle,
        f: impl FnOnce(&mut Boot) -> Res<()>,
    ) -> Res<Vec<Arc<dyn crate::Lifecycle>>> {
        let mut boot = Boot {
            core: self.core.clone(),
            services: self.services.clone(),
            platform: self.platform.clone(),
            confirm: self.gate.clone(),
            registry: std::mem::take(&mut self.registry),
            lifecycles: vec![],
            rt,
        };
        let out = f(&mut boot);
        self.registry = boot.registry;
        out.map(|()| boot.lifecycles)
    }
    pub fn ctx(&self) -> ToolCtx {
        ToolCtx {
            core: self.core.clone(),
            services: self.services.clone(),
            platform: self.platform.clone(),
            gate: self.gate.clone(),
            cancel: Cancel::default(),
            attached_file: None,
            call_tool: None,
            private: false,
        }
    }
    /// A notes folder with a research area that the user chose.
    pub fn research_area(&self) -> PathBuf {
        let folder = self.core.paths.user_home().join("Documents/Vault/research");
        std::fs::create_dir_all(&folder).unwrap();
        let set = |key, path: &Path| self.core.config.set(key, path.to_string_lossy().into()).unwrap();
        set("notes_folder", folder.parent().unwrap());
        set("notes_research", &folder);
        folder
    }
    /// The whole result of one tool call.
    pub fn run(&self, tool: &str, args: Value) -> ToolResult {
        self.registry.call(tool, args, &self.ctx(), 4_000)
    }
    /// Its text.
    pub fn call(&self, tool: &str, args: Value) -> String {
        self.run(tool, args).text
    }
    /// Clicks Yes or No on the pending confirmation and returns what was then announced.
    pub fn answer(&self, accepted: bool) -> String {
        let key = self
            .events
            .lock()
            .iter()
            .rev()
            .find_map(|e| match e {
                Event::ConfirmRequested { key, .. } => Some(key.clone()),
                _ => None,
            })
            .expect("no confirmation was requested");
        self.core.bus.publish(Event::ConfirmAnswered { key, accepted });
        self.session.texts().last().cloned().unwrap_or_default()
    }
    /// Published events of one kind.
    pub fn seen(&self, kind: EventKind) -> Vec<Event> {
        self.events.lock().iter().filter(|e| e.kind() == kind).cloned().collect()
    }
}

/// Fails unless each named tool has the shape recorded in spec/legacy_tools.json. Every tool crate
/// has one test that calls this with all its tools.
pub fn assert_matches_legacy(reg: &Registry, names: &[&str]) {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../spec/legacy_tools.json");
    let spec: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    for name in names {
        let tool = reg.get(name).unwrap_or_else(|| panic!("{name} is not registered"));
        let want = spec.get(*name).unwrap_or_else(|| panic!("{name} is not a legacy tool"));
        assert_eq!(tool.differs_from(want), None, "{name}");
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::tool::Tool;
    use serde_json::json;

    #[test]
    fn time_moves_only_when_told() {
        let time = FakeTime::new();
        let (inner, hits) = (time.clone(), Arc::new(Mutex::new(vec![])));
        let log = hits.clone();
        time.after(
            10.0,
            Box::new(move || {
                let (at, log2) = (inner.mono(), log.clone());
                log.lock().push(at);
                inner.after(5.0, Box::new(move || log2.lock().push(at + 5.0)));
            }),
        );
        time.advance(20.0);
        assert_eq!((hits.lock().clone(), time.mono()), (vec![1010.0, 1015.0], 1020.0));
        let noon = NaiveDate::from_ymd_opt(2026, 5, 1).unwrap().and_hms_opt(12, 0, 0).unwrap();
        time.set_now(noon);
        assert_eq!((time.now(), time.mono()), (noon, 1020.0));
    }

    #[test]
    fn unplanned_traffic_panics() {
        let bed = TestBed::new();
        let (net, proc) = (bed.net.clone(), bed.proc.clone());
        assert!(std::thread::spawn(move || net.send(&Req::get("https://a.test"))).join().is_err());
        assert!(std::thread::spawn(move || proc.run(&Cmd::new(["rm"]))).join().is_err());
        bed.proc.on(&["git"], "old");
        bed.proc.on(&["git", "status"], "clean");
        assert_eq!(bed.core.proc.run(&Cmd::new(["git", "status", "-s"])).text(), "clean");
        assert_eq!(bed.core.proc.which("ffmpeg").as_deref(), Some("ffmpeg"));
        bed.proc.missing.lock().push("ffmpeg".into());
        assert_eq!(bed.core.proc.which("ffmpeg"), None);
    }

    #[test]
    fn install_keeps_the_tools_and_returns_the_lifecycles() {
        struct Beat;
        impl crate::Lifecycle for Beat {
            fn name(&self) -> &'static str {
                "beat"
            }
        }
        let mut bed = TestBed::new();
        let made = bed.install(rt(), |boot| {
            boot.registry.add(Tool::new("hello", "Says hello.", |_, _| Ok("Hello.")));
            boot.lifecycles.push(Arc::new(Beat));
            Ok(())
        });
        assert_eq!(made.unwrap()[0].name(), "beat");
        assert_eq!(bed.call("hello", json!({})), "Hello.");
    }

    #[test]
    fn front_app_changes_reach_subscribers_until_dropped() {
        let (p, seen) = (FakePlatform::default(), Arc::new(Mutex::new(vec![])));
        let log = seen.clone();
        let guard = p.on_frontmost_changed(Arc::new(move |a, _| log.lock().push(a.to_owned())));
        p.switch_to("Notes", "x");
        drop(guard);
        p.switch_to("Mail", "y");
        assert_eq!((seen.lock().clone(), p.frontmost().0), (vec!["Notes".to_owned()], "Mail".into()));
    }
}
