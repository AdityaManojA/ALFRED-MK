//! Service traits and the bag that holds them. Crates reach each other only through these.
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use chrono::{NaiveDate, NaiveDateTime};
use parking_lot::RwLock;
use serde_json::Value;

use crate::bus::{Playback, State};
use crate::tool::Cancel;
use crate::{AlfredError, Res};

// ---- session (alfred-session) ----
/// An app prompt for the model. tag "ANNOUNCE" sends "[ANNOUNCE] Tell the user this now, in one
/// short sentence: <text>"; any other tag sends "[<tag>] <text>".
#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    pub text: String,
    pub tag: String,
    pub key: String,
    pub priority: i32,
    pub ttl_s: f64,
    pub tools_allowed: bool,
    pub needs_awake: bool,
    /// Goes out with the text, in the same turn.
    pub image: Option<Vec<u8>>,
    /// It answers a question about the screen: nothing of it reaches the memory.
    pub private: bool,
}
impl Prompt {
    pub fn announce(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tag: "ANNOUNCE".into(),
            key: String::new(),
            priority: 5,
            ttl_s: 120.0,
            tools_allowed: false,
            needs_awake: false,
            image: None,
            private: false,
        }
    }
    pub fn tagged(tag: &str, text: impl Into<String>) -> Self {
        Self { tag: tag.into(), ..Self::announce(text) }
    }
    /// The same non-empty key replaces a queued prompt.
    pub fn key(mut self, k: &str) -> Self {
        self.key = k.into();
        self
    }
    pub fn priority(mut self, p: i32) -> Self {
        self.priority = p;
        self
    }
    pub fn ttl(mut self, s: f64) -> Self {
        self.ttl_s = s;
        self
    }
    pub fn tools_allowed(mut self) -> Self {
        self.tools_allowed = true;
        self
    }
    pub fn needs_awake(mut self) -> Self {
        self.needs_awake = true;
        self
    }
    pub fn private(mut self, on: bool) -> Self {
        self.private = on;
        self
    }
}
/// Every method is thread-safe and returns at once.
pub trait SessionApi: Send + Sync {
    /// Queued until the conversation is idle; never interrupts speech. Offline or expired: shown
    /// as a Toast instead.
    fn say(&self, prompt: Prompt);
    fn send_user_text(&self, text: &str, source: &str);
    fn send_image(&self, jpeg: Vec<u8>, note: &str);
    fn interrupt(&self);
    fn sleep(&self, reason: &str);
    fn wake(&self, reason: &str);
    fn reconnect(&self, reason: &str, fresh: bool);
    fn request_shutdown(&self);
    /// A fresh session; publishes ChatCleared.
    fn clear_chat(&self);
    fn state(&self) -> State;
    /// No link and none on the way, so say() would only show a Toast. After a long sleep the state is
    /// Offline too, but then a wake or a prompt connects at once: that is false here.
    fn is_offline(&self) -> bool {
        self.state() == State::Offline
    }
    fn is_awake(&self) -> bool;
    /// Model turn, tool running or user speaking.
    fn is_busy(&self) -> bool;
    /// 24 kHz sound that is not a reply (a voice sample), with the microphone shut as for one.
    fn play(&self, pcm: Vec<i16>);
    /// Since the last real user input.
    fn seconds_since_user(&self) -> f64;
    fn hold_prompts(&self, seconds: f64);
}

// ---- brain (alfred-gemini) ----
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Fast,
    Smart,
    /// One step of a browser or app job: the best model that answers within seconds, and it thinks
    /// first.
    Steps,
    /// As Steps: divides a task into parts.
    Plan,
    /// As Steps, but the models for quick answers come first: the best one has few requests a day.
    LightSteps,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub prompt: String,
    pub tier: Tier,
    pub parts: Vec<(Vec<u8>, String)>,
    /// json(): pictures at medium resolution, half the tokens. Too coarse to find a small icon.
    pub medium_pictures: bool,
    pub timeout_s: f64,
}
impl Ask {
    pub fn fast(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            tier: Tier::Fast,
            parts: vec![],
            medium_pictures: false,
            timeout_s: 20.0,
        }
    }
    pub fn smart(prompt: impl Into<String>) -> Self {
        Self { tier: Tier::Smart, ..Self::fast(prompt) }
    }
    pub fn steps(prompt: impl Into<String>) -> Self {
        Self { tier: Tier::Steps, timeout_s: 36.0, ..Self::fast(prompt) }
    }
    pub fn plan(prompt: impl Into<String>) -> Self {
        Self { tier: Tier::Plan, ..Self::steps(prompt) }
    }
    pub fn light_steps(prompt: impl Into<String>) -> Self {
        Self { tier: Tier::LightSteps, ..Self::steps(prompt) }
    }
    /// An image, audio or PDF part.
    pub fn part(mut self, bytes: Vec<u8>, mime: &str) -> Self {
        self.parts.push((bytes, mime.into()));
        self
    }
    pub fn medium_pictures(mut self) -> Self {
        self.medium_pictures = true;
        self
    }
    pub fn timeout(mut self, s: f64) -> Self {
        self.timeout_s = s;
        self
    }
}
/// Web pages that a search came from: (title, address).
pub type Pages = Vec<(String, String)>;
/// What Google says about a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCheck {
    Works,
    Wrong,
    /// The key is right.
    QuotaUsedUp,
    /// No connection, or Google has trouble of its own.
    NoAnswer,
}
/// How `Llm::trouble` begins when every model has used up its day: nobody waits for that.
pub const DAY_IS_OVER: &str = "The Gemini quota for today is used up";
/// One-shot Gemini calls. They block, never fail loudly, and give None on any failure.
pub trait Llm: Send + Sync {
    fn text(&self, ask: &Ask) -> Option<String>;
    fn json(&self, ask: &Ask) -> Option<Value>;
    /// Google-grounded answer; None on failure or while the quota breaker is open.
    fn search(&self, query: &str, timeout_s: f64) -> Option<String>;
    /// search(), and the pages it drew on.
    fn search_pages(&self, query: &str, timeout_s: f64) -> Option<(String, Pages)> {
        self.search(query, timeout_s).map(|t| (t, vec![]))
    }
    /// search() would be refused right now: its quota is used up. Asks nobody.
    fn search_closed(&self) -> bool {
        false
    }
    /// After a None: what the user should hear when it was the quota or an overload.
    fn trouble(&self) -> Option<String> {
        None
    }
    /// The model that gave the last answer this thread got.
    fn answered(&self) -> Option<String> {
        None
    }
    /// One small call with this key, which need not be the saved one. Never logs it.
    fn check_key(&self, _key: &str) -> KeyCheck {
        KeyCheck::NoAnswer
    }
}
/// The error of a tool whose one-shot call gave nothing: the quota when that was it, else `what`.
pub fn llm_failed(llm: &dyn Llm, what: impl Into<String>) -> AlfredError {
    AlfredError::user(llm.trouble().unwrap_or_else(|| what.into()))
}
pub trait Memory: Send + Sync {
    fn get(&self, category: &str, key: &str) -> Option<String>;
    /// A sentence.
    fn save(&self, category: &str, key: &str, value: &str) -> Res<String>;
    fn forget(&self, category: &str, key: &str) -> Res<bool>;
    /// (category, key, value)
    fn search(&self, query: &str, limit: usize) -> Vec<(String, String, String)>;
    fn prompt_block(&self) -> String;
    /// Keeps a finished conversation on disk, without typed text and secrets, until it is learned from.
    fn keep_talk(&self, _lines: &[String]) -> Res<()> {
        Ok(())
    }
    /// Learns from every kept conversation. Blocks for a model call each; call it on a worker.
    fn learn(&self, _llm: &dyn Llm) {}
    /// Every fact, promise and conversation, for good. Watches ("monitors") stay.
    fn forget_everything(&self) -> Res<()> {
        crate::bail!("Memory is not available right now.")
    }
    /// A raw top-level key such as "monitors".
    fn section(&self, name: &str, default: Value) -> Value;
    fn set_section(&self, name: &str, value: Value) -> Res<()>;
}

/// spec/prompt.txt filled in; built once per connection, off the UI thread.
pub trait PromptBuilder: Send + Sync {
    /// missing: what is not set up, so its tools are not declared.
    fn build(&self, missing: &[&str]) -> String;
}

// ---- services ----
/// Stored tasks keep the on-disk JSON shape (id, name, trigger_time, recurrence, action_type,
/// payload, status, warned, acknowledged).
pub trait Scheduler: Send + Sync {
    /// recurrence "once" | "daily"; action_type "speak" | "reminder" | "macro" | "job"; payload is an
    /// object, or text that becomes {"message": text}. Returns the stored task.
    fn add(
        &self,
        name: &str,
        when: NaiveDateTime,
        recurrence: &str,
        action_type: &str,
        payload: Value,
    ) -> Res<Value>;
    /// How many were cancelled.
    fn cancel(&self, id_or_name: &str) -> Res<usize>;
    fn tasks(&self, active_only: bool) -> Vec<Value>;
    fn due_on(&self, day: NaiveDate) -> Vec<Value>;
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewsItem {
    pub title: String,
    pub url: String,
    pub source: String,
    pub snippet: String,
    pub date: String,
}
pub trait Search: Send + Sync {
    /// A spoken-length answer. mode: "search" | "news" | "research" | "price" | "compare" (query: "A, B in
    /// terms of price"), or "background", a search that nobody waits for and that may take longer,
    /// or "private", the same but only Gemini sees the words.
    fn web(&self, query: &str, mode: &str) -> Res<String>;
    /// web(), and the pages it came from. None for news.
    fn found(&self, query: &str, mode: &str) -> Res<(String, Pages)> {
        self.web(query, mode).map(|t| (t, vec![]))
    }
    fn news(&self, query: &str, max_results: usize) -> Res<Vec<NewsItem>>;
    /// news() without grounded search, for checks that nobody asked for. Err when the feed cannot be read.
    fn headlines(&self, query: &str, max_results: usize) -> Res<Vec<NewsItem>> {
        self.news(query, max_results)
    }
    /// Why no search can be answered right now: grounded search is closed and the free sources just failed.
    /// Asks nobody.
    fn down(&self) -> Option<String> {
        None
    }
    /// The words of a public web page.
    fn page(&self, url: &str) -> Res<String> {
        let _ = url;
        Err(AlfredError::unsupported())
    }
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MailItem {
    pub sender: String,
    pub subject: String,
    pub snippet: String,
}
pub trait Mail: Send + Sync {
    fn configured(&self) -> bool;
    /// (total unread, newest first)
    fn unread(&self, max_count: usize) -> Res<(usize, Vec<MailItem>)>;
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Capture {
    pub jpeg: Vec<u8>,
    /// "[IMAGE SOURCE: SCREEN CAPTURE]" or "[IMAGE SOURCE: WEBCAM]"
    pub note: String,
    /// "[WINDOW_CONTEXT] App: ... | Title: ... | Monitor: ..."
    pub context: String,
}
/// Text and its box as fractions of the image, origin top left.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OcrLine {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
pub trait Vision: Send + Sync {
    /// Monitors count from 1.
    fn screen(&self, monitor: u32) -> Res<Capture>;
    /// Only this part of the desktop.
    fn area(&self, at: crate::marks::Area) -> Res<Capture> {
        let _ = at;
        Err(AlfredError::unsupported())
    }
    /// The screen is locked or the display sleeps: a picture of it shows nothing.
    fn screen_off(&self) -> bool {
        false
    }
    /// Two pictures of the screen look the same, the clock in the menu bar aside. False when unsure.
    fn same(&self, one: &[u8], other: &[u8]) -> bool {
        let _ = (one, other);
        false
    }
    fn camera(&self) -> Res<Capture>;
    fn close_camera(&self) -> String;
    fn ocr(&self, image: &[u8]) -> Res<Vec<OcrLine>>;
}
#[derive(Debug, Clone, PartialEq)]
pub struct VideoStatus {
    pub state: Playback,
    pub title: String,
    pub position_s: f64,
    pub duration_s: f64,
    pub volume: u8,
}
pub trait Video: Send + Sync {
    /// Query or URL; "Starting <title>." Starts nothing once cancelled or stopped.
    fn play(&self, target: &str, start_s: f64, cancel: &Cancel) -> Res<String>;
    /// toggle | pause | resume | stop | fullscreen | replay | seek | seek_rel | volume | louder |
    /// quieter | mute | unmute | query_time
    fn command(&self, action: &str, value: f64) -> Res<String>;
    fn status(&self) -> VideoStatus;
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MusicStatus {
    pub playing: bool,
    pub track: String,
    pub volume: u8,
}
pub trait Music: Send + Sync {
    /// play | pause | toggle | next | prev | stop | volume
    fn command(&self, action: &str, value: f64) -> Res<String>;
    fn status(&self) -> MusicStatus;
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FocusStatus {
    pub active: bool,
    pub label: String,
    pub minutes_left: i64,
    pub paused: bool,
}
pub trait Focus: Send + Sync {
    fn status(&self) -> FocusStatus;
}
pub trait Watch: Send + Sync {
    fn summary(&self) -> String;
    fn stop_all(&self) -> usize;
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Quote {
    pub symbol: String,
    pub display_name: String,
    pub price: f64,
    pub change_pct: f64,
    pub currency: String,
}
pub trait Market: Send + Sync {
    fn quote(&self, symbol: &str) -> Option<Quote>;
    fn watches(&self) -> Vec<Value>;
}
pub trait Phone: Send + Sync {
    /// Starts the server on first use; publishes PhonePairing.
    fn start_pairing(&self);
    fn stop(&self);
    fn is_linked(&self) -> bool;
}

// ---- the bag ----
/// Filled once at boot. Empty = the feature is absent or failed to start.
pub struct Slot<T: ?Sized> {
    label: &'static str,
    cell: OnceLock<Arc<T>>,
}
impl<T: ?Sized> Slot<T> {
    const fn new(label: &'static str) -> Self {
        Self { label, cell: OnceLock::new() }
    }
    /// A second set is ignored and logged.
    pub fn set(&self, v: Arc<T>) {
        if self.cell.set(v).is_err() {
            log::error!("{} was set twice", self.label);
        }
    }
    pub fn get(&self) -> Option<Arc<T>> {
        self.cell.get().cloned()
    }
    /// Err "<Label> is not available right now."
    pub fn need(&self) -> Res<Arc<T>> {
        self.get().ok_or_else(|| AlfredError::user(format!("{} is not available right now.", self.label)))
    }
}
macro_rules! bag {
    ($($name:ident: $t:ty = $label:literal),* $(,)?) => {
        pub struct Services {
            $( pub $name: Slot<$t>, )*
            ext: RwLock<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
        }
        impl Default for Services {
            fn default() -> Self { Self { $( $name: Slot::new($label), )* ext: RwLock::default() } }
        }
        impl Services {
            /// slot name -> filled, for the boot log and --check.
            pub fn loaded(&self) -> Vec<(&'static str, bool)> {
                vec![$( (stringify!($name), self.$name.cell.get().is_some()) ),*]
            }
            /// The same services with another brain: what a job asks can be counted, and refused.
            pub fn with_llm(&self, llm: Arc<dyn Llm>) -> Self {
                let own = Self { ext: RwLock::new(self.ext.read().clone()), ..Self::default() };
                own.llm.set(llm);
                $( if let Some(v) = self.$name.get().filter(|_| own.$name.get().is_none()) {
                    own.$name.set(v);
                } )*
                own
            }
        }
    };
}
bag! {
    session: dyn SessionApi = "Session",
    audio_in: dyn crate::audio::MicSource = "The microphone",
    audio_out: dyn crate::audio::SpeakerSink = "The speaker",
    wake: dyn crate::audio::WakeDetector = "The wake word",
    ducker: dyn crate::audio::Ducker = "Ducking",
    llm: dyn Llm = "Gemini",
    memory: dyn Memory = "Memory",
    scheduler: dyn Scheduler = "Scheduler",
    search: dyn Search = "Search",
    mail: dyn Mail = "Mail",
    vision: dyn Vision = "Vision",
    video: dyn Video = "Video",
    music: dyn Music = "Music",
    focus: dyn Focus = "Focus",
    watch: dyn Watch = "Watch",
    market: dyn Market = "Market",
    phone: dyn Phone = "Phone",
    link: dyn crate::link::LinkFactory = "The live link",
    prompt: dyn PromptBuilder = "The system prompt",
    devices: dyn crate::audio::AudioDevices = "The device list",
    // All tools, for a tool that uses others. Filled when the registry is complete.
    tools: crate::tool::Registry = "The tool list",
}
impl Services {
    /// A concrete service for tools of the same crate (e.g. Spotify, FocusSessions). Never used
    /// across crates.
    pub fn put_ext<T: Any + Send + Sync>(&self, v: Arc<T>) {
        self.ext.write().insert(TypeId::of::<T>(), v);
    }
    pub fn ext<T: Any + Send + Sync>(&self) -> Res<Arc<T>> {
        self.ext
            .read()
            .get(&TypeId::of::<T>())
            .cloned()
            .and_then(|a| a.downcast().ok())
            .ok_or_else(|| AlfredError::user("That is not available right now."))
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::{FakeLlm, FakeSession};

    #[test]
    fn slots_and_extras() {
        let s = Services::default();
        let say = |e: AlfredError| e.say;
        assert_eq!(s.audio_out.need().err().map(say).unwrap(), "The speaker is not available right now.");
        s.llm.set(Arc::new(FakeLlm::default()));
        s.llm.set(Arc::new(FakeLlm::default())); // ignored
        assert_eq!(s.loaded().into_iter().filter(|l| l.1).collect::<Vec<_>>(), [("llm", true)]);
        assert!(s.ext::<FakeSession>().is_err());
        s.session.set(Arc::new(FakeSession::default()));
        let (own, llm) = (s.with_llm(Arc::new(FakeLlm::default())), s.llm.get().unwrap());
        assert!(own.session.get().is_some() && !Arc::ptr_eq(&own.llm.get().unwrap(), &llm));
        let own = Arc::new(FakeSession::default());
        s.put_ext(own.clone());
        assert!(Arc::ptr_eq(&s.ext::<FakeSession>().unwrap(), &own));
    }
}
