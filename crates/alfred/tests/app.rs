//! The whole app over fakes: every install(), the real session, services and tools. Only the link,
//! the sound devices and the OS are fake.
#[path = "../../alfred-session/tests/fake_link.rs"]
mod fake_link;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use alfred_app::check::tool_problems;
use alfred_app::lifecycle::App;
use alfred_app::wiring;
use alfred_core::audio::*;
use alfred_core::bus::{Link, WakeState};
use alfred_core::link::{ClientMsg, ServerEvent, ToolCall};
use alfred_core::platform::{Guarded, Platform};
use alfred_core::proc::Proc;
use alfred_core::testkit::{TestBed, assert_matches_legacy, rt};
use alfred_core::time::{Job, Workers};
use alfred_core::*;
use fake_link::FakeLink;
use parking_lot::Mutex;

/// Microphone, speaker, wake word, ducking and device list in one.
#[derive(Default)]
struct Sound {
    mic: Mutex<Option<ChunkFn>>,
    drained: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
    playing: Mutex<bool>,
    listening: Mutex<Option<Arc<dyn Fn(f32) + Send + Sync>>>,
}
impl Sound {
    fn drain(&self) {
        *self.playing.lock() = false;
        let to = self.drained.lock().clone();
        to.iter().for_each(|f| f());
    }
}
impl MicSource for Sound {
    fn open(&self, on_chunk: ChunkFn) {
        *self.mic.lock() = Some(on_chunk);
    }
    fn close(&self) {
        *self.mic.lock() = None;
    }
    fn reopen(&self) {}
    fn is_open(&self) -> bool {
        self.mic.lock().is_some()
    }
    fn add_tap(&self, _f: TapFn) -> Guarded {
        Guarded { undo: None }
    }
    fn device_name(&self) -> String {
        "Fake".into()
    }
}
impl SpeakerSink for Sound {
    fn open(&self) {}
    fn close(&self) {}
    fn reopen(&self) {}
    fn play(&self, _pcm: &[i16]) {
        *self.playing.lock() = true;
    }
    fn flush(&self) {
        if *self.playing.lock() {
            self.drain();
        }
    }
    fn pending_s(&self) -> f64 {
        0.0
    }
    fn idle_since(&self) -> Option<f64> {
        (!*self.playing.lock()).then_some(0.0)
    }
    fn on_drained(&self, f: Arc<dyn Fn() + Send + Sync>) {
        self.drained.lock().push(f);
    }
    fn add_tap(&self, _f: TapFn) -> Guarded {
        Guarded { undo: None }
    }
    fn device_name(&self) -> String {
        "Fake".into()
    }
}
impl WakeDetector for Sound {
    fn start(&self, on_wake: Arc<dyn Fn(f32) + Send + Sync>) {
        *self.listening.lock() = Some(on_wake);
    }
    fn stop(&self) {
        *self.listening.lock() = None;
    }
    fn feed(&self, _pcm: &[i16]) {}
    fn status(&self) -> WakeState {
        WakeState::Ready
    }
}
impl Ducker for Sound {
    fn duck(&self) {}
    fn restore(&self) {}
}
impl AudioDevices for Sound {
    fn list(&self, _kind: DeviceKind) -> Res<Vec<String>> {
        Ok(vec!["Fake".into()])
    }
}

/// Runs jobs inline and counts them: each would be a thread in the app.
#[derive(Default)]
struct Counting(AtomicUsize);
impl Workers for Counting {
    fn spawn(&self, _name: &str, f: Job) {
        self.0.fetch_add(1, Ordering::SeqCst);
        f()
    }
}

struct Rig {
    bed: TestBed,
    app: Arc<App>,
    link: FakeLink,
    mic: Arc<Sound>,
    out: Arc<Sound>,
    wake: Arc<Sound>,
    workers: Arc<Counting>,
    exits: Arc<Mutex<Vec<i32>>>,
}
impl Rig {
    /// Everything built, nothing started.
    fn new(key: &str) -> Self {
        let mut bed = TestBed::new();
        if !key.is_empty() {
            bed.core.config.set("gemini_api_key", key.into()).unwrap();
        }
        let workers = Arc::new(Counting::default());
        let core = Arc::get_mut(&mut bed.core).expect("nobody else has the core yet");
        core.workers = workers.clone();
        // What wiring::core() connects.
        let bus = core.bus.clone();
        let changed = move |keys: &[String]| bus.publish(Event::ConfigChanged { keys: keys.to_vec() });
        core.config.on_change(Arc::new(changed));

        let (link, services) = (FakeLink::default(), Arc::new(Services::default()));
        let [mic, out, wake]: [Arc<Sound>; 3] = Default::default();
        services.link.set(Arc::new(link.clone()));
        services.llm.set(bed.llm.clone());
        services.audio_in.set(mic.clone());
        services.audio_out.set(out.clone());
        services.wake.set(wake.clone());
        services.ducker.set(wake.clone());
        services.devices.set(wake.clone());
        let platform: Arc<dyn Platform> = bed.platform.clone();
        let rt = tokio::runtime::Handle::current();
        let (boot, failed) = wiring::build(bed.core.clone(), platform, services, rt);
        assert_eq!(failed, Vec::<&str>::new());
        let exits: Arc<Mutex<Vec<i32>>> = Arc::default();
        let log = exits.clone();
        let app = App::new(boot, move |code| log.lock().push(code));
        Self { bed, app, link, mic, out, wake, workers, exits }
    }
    async fn online() -> Self {
        let rig = Self::new("test-key");
        rig.app.start();
        rig.until("a connection", |r| {
            r.bed
                .seen(EventKind::LinkStatus)
                .iter()
                .any(|e| matches!(e, Event::LinkStatus { link: Link::Online, .. }))
        })
        .await;
        rig
    }
    async fn settle(&self) {
        for _ in 0..60 {
            tokio::task::yield_now().await;
        }
    }
    /// Real time, for what runs on tokio's blocking threads and on tool threads.
    async fn until(&self, what: &str, ready: impl Fn(&Self) -> bool) {
        for _ in 0..3000 {
            self.settle().await;
            if ready(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("waited in vain for {what}: {:?}", self.bed.events.lock());
    }
    /// Both clocks, second by second.
    async fn pass(&self, secs: u32) {
        for _ in 0..secs {
            self.bed.time.advance(1.0);
            tokio::time::advance(Duration::from_secs(1)).await;
            self.settle().await;
        }
    }
    fn texts(&self) -> Vec<String> {
        let one = |m: &ClientMsg| if let ClientMsg::Text(t) = m { Some(t.clone()) } else { None };
        self.link.state().sent.iter().filter_map(one).collect()
    }
    fn answers(&self) -> Vec<String> {
        let one = |m: &ClientMsg| match m {
            ClientMsg::ToolResponse { text, .. } => Some(text.clone()),
            _ => None,
        };
        self.link.state().sent.iter().filter_map(one).collect()
    }
    /// The model calls a tool; its answer.
    async fn tool(&self, name: &str, args: Value) -> String {
        let n = self.answers().len();
        let Value::Object(args) = args else { panic!("arguments are an object") };
        let call = ToolCall { id: format!("call-{n}"), name: name.into(), args };
        self.link.push([Ok(ServerEvent::ToolCalls(vec![call]))]);
        self.until(name, |r| r.answers().len() > n).await;
        self.answers()[n].clone()
    }
    /// The model speaks and is heard to the end.
    async fn reply(&self) {
        self.link.push([ServerEvent::Audio(vec![1; 512]), ServerEvent::TurnDone].map(Ok));
        self.until("the end of the reply", |r| r.link.idle() && *r.out.playing.lock()).await;
        self.out.drain();
        self.settle().await;
        self.pass(1).await;
    }
    async fn user(&self, text: &str) {
        self.bed.core.bus.publish(Event::UserText { text: text.into(), source: "ui".into() });
        self.until("the user's text", |r| r.texts().iter().any(|t| t == text)).await;
    }
    fn down(&self) -> usize {
        self.bed.seen(EventKind::ShuttingDown).len()
    }
}

#[test]
fn all_87_tools_are_registered_as_the_spec_records_them() {
    let bed = TestBed::new();
    let services = Arc::new(Services::default());
    let (boot, failed) = wiring::build(bed.core.clone(), bed.platform.clone(), services, rt());
    assert_eq!(failed, Vec::<&str>::new());
    let names = boot.registry.names();
    assert_eq!(names.len(), 87);
    assert_matches_legacy(&boot.registry, &names);
    assert_eq!(tool_problems(&boot.registry), Vec::<String>::new());
    let empty: Vec<_> = boot.services.loaded().into_iter().filter(|s| !s.1).map(|s| s.0).collect();
    assert_eq!(empty, ["session", "tools"]); // the slots that App::new fills
}

#[test]
fn a_missing_a_changed_and_an_extra_tool_are_reported() {
    let mut reg = Registry::new();
    reg.add(Tool::new("calculate", "d", |_, _| Ok("")).param("expression", tool::number("x")));
    reg.add(Tool::new("alexa", "d", |_, _| Ok("")));
    let problems = tool_problems(&reg);
    assert_eq!(problems.len(), 88); // 86 missing, one changed, one extra
    assert!(problems.iter().any(|p| p.starts_with("calculate: params")));
    assert!(problems.contains(&"alexa is not in the spec".to_owned()));
}

#[tokio::test(start_paused = true)]
async fn a_conversation_with_a_tool_and_a_confirmation() {
    let r = Rig::online().await;
    {
        let link = r.link.state();
        let declared = &link.setups[0].tools;
        let spec: Value = serde_json::from_str(include_str!("../../../spec/legacy_tools.json")).unwrap();
        let mut hidden: Vec<_> = spec.as_object().unwrap().keys().map(String::as_str).collect();
        // Steam may be installed on this computer
        hidden.retain(|n| *n != "game_updater" && !declared.iter().any(|t| t["name"] == *n));
        hidden.sort();
        // Gmail and Spotify have no sign-in here, the others work only on a Mac
        let want: &[&str] = if cfg!(target_os = "macos") {
            &["gmail_manager", "spotify_control"]
        } else {
            &[
                "app_task",
                "audio_core",
                "browser_task",
                "gmail_manager",
                "hud_video",
                "show_on_screen",
                "spotify_control",
            ]
        };
        assert_eq!(hidden, want);
        assert!(link.setups[0].system_prompt.contains("no tool of yours does it: Gmail"));
    }
    assert!(r.mic.is_open());
    r.user("What is 17 times 3?").await;
    assert_eq!(r.tool("calculate", json!({"expression": "17*3"})).await, "17*3 = 51");
    r.reply().await;

    r.user("Restart the computer").await;
    let answer = r.tool("computer_settings", json!({"action": "restart"})).await;
    assert!(answer.starts_with("[CONFIRMATION_PENDING]"), "{answer}");
    r.reply().await;
    assert!(!r.bed.platform.called().iter().any(|c| c.starts_with("power")));
    let Some(Event::ConfirmRequested { key, .. }) = r.bed.seen(EventKind::ConfirmRequested).pop() else {
        panic!("no question on screen")
    };
    r.bed.core.bus.publish(Event::ConfirmAnswered { key, accepted: true });
    assert!(r.bed.platform.called().contains(&"power Restart".to_owned()));
    r.until("the announcement", |r| r.texts().iter().any(|t| t.contains("Restarting the computer."))).await;
    r.link.check();
}

#[tokio::test(start_paused = true)]
async fn without_a_key_he_asks_for_one_and_then_connects() {
    let r = Rig::new("");
    r.app.start();
    r.until("the setup request", |r| r.bed.seen(EventKind::NeedsSetup).len() == 1).await;
    assert_eq!(r.link.state().setups.len(), 0);
    r.bed.core.config.set("gemini_api_key", "new-key".into()).unwrap();
    r.bed.core.bus.publish(Event::ApiKeySaved);
    r.until("a connection", |r| r.link.connected()).await;
    assert_eq!(r.link.state().setups[0].api_key, "new-key");
}

#[tokio::test(start_paused = true)]
async fn ten_idle_minutes_start_nothing_and_the_wake_word_brings_him_back() {
    let r = Rig::online().await;
    r.settle().await;
    let (threads, launches) = (r.workers.0.load(Ordering::SeqCst), r.bed.proc.launches());
    r.pass(595).await;
    let asleep = Event::StateChanged { state: State::Sleeping };
    assert_eq!(r.bed.seen(EventKind::StateChanged).last(), Some(&asleep));
    r.pass(10).await; // the idle socket is given up; the wake word still listens
    assert!(!r.link.connected());
    assert_eq!(r.workers.0.load(Ordering::SeqCst), threads);
    assert_eq!((r.bed.proc.launches(), r.bed.net.sent.lock().len()), (launches, 0));
    assert_eq!(r.texts(), Vec::<String>::new());
    assert!(r.mic.is_open());
    let heard = r.wake.listening.lock().clone().expect("nobody listens for the wake word");
    heard(0.9);
    r.until("a connection", |r| r.link.connected()).await;
    assert!(r.wake.listening.lock().is_none());
    r.link.check();
}

#[tokio::test(start_paused = true)]
async fn quit_says_goodbye_and_stops_everything() {
    let r = Rig::online().await;
    r.user("Good evening").await; // asleep he would leave without a word
    r.reply().await;
    r.bed.core.bus.publish(Event::QuitRequested);
    assert_eq!(r.down(), 1); // at once: the window closes
    r.until("the goodbye", |r| r.texts().iter().any(|t| t.contains("Goodbye"))).await;
    r.reply().await;
    let app = r.app.clone();
    tokio::task::spawn_blocking(move || app.finish()).await.unwrap();
    assert!(!r.mic.is_open() && !r.link.connected());
    assert_eq!((r.down(), r.exits.lock().len()), (1, 0));
    r.link.check();
}

#[tokio::test(start_paused = true)]
async fn the_shutdown_tool_closes_the_window_after_the_farewell() {
    let r = Rig::online().await;
    r.user("Shut yourself down").await;
    r.tool("shutdown_alfred", json!({"confirmation": true})).await;
    assert_eq!(r.down(), 0);
    r.reply().await;
    r.until("the shutdown", |r| r.down() == 1).await;
    let app = r.app.clone();
    tokio::task::spawn_blocking(move || app.finish()).await.unwrap();
    assert_eq!(r.exits.lock().len(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_second_quit_request_forces_the_exit() {
    let r = Rig::online().await;
    for _ in 0..3 {
        r.bed.core.bus.publish(Event::QuitRequested);
    }
    assert!(r.exits.lock().is_empty());
    r.bed.time.advance(2.0);
    assert_eq!((r.exits.lock().clone(), r.down()), (vec![1], 1));
}

#[tokio::test(start_paused = true)]
async fn a_quit_before_the_window_came_up_starts_nothing() {
    let r = Rig::new("test-key");
    r.bed.core.bus.publish(Event::QuitRequested);
    r.app.start();
    r.app.finish(); // returns at once
    r.settle().await;
    assert!(!r.link.connected() && !r.mic.is_open());
}

#[tokio::test(start_paused = true)]
async fn the_login_item_follows_the_setting() {
    let r = Rig::new("");
    r.bed.core.config.set("city", "Pune".into()).unwrap();
    r.bed.core.config.set("start_at_login", true.into()).unwrap();
    assert_eq!(r.bed.platform.called(), ["set_autostart true"]);
}
