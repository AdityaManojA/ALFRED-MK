//! In-process publish/subscribe with one Event enum.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Weak, mpsc};

use parking_lot::Mutex;

/// Declares Event and the field-less EventKind from one list.
macro_rules! events {
    ($( $(#[$m:meta])* $name:ident $({ $($f:ident : $t:ty),* $(,)? })? ),* $(,)?) => {
        #[derive(Debug, Clone, PartialEq)]
        pub enum Event { $( $(#[$m])* $name $({ $($f: $t),* })? ),* }
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum EventKind { $( $name ),* }
        impl Event {
            pub fn kind(&self) -> EventKind {
                match self { $( Event::$name { .. } => EventKind::$name ),* }
            }
        }
        impl EventKind { pub const ALL: &'static [EventKind] = &[ $( EventKind::$name ),* ]; }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    Offline,
    Initialising,
    Idle,
    Listening,
    Thinking,
    Speaking,
    Sleeping,
    Muted,
}
impl State {
    /// Lower-case wire name ("offline", ...), used by the phone link and logs.
    pub fn name(self) -> &'static str {
        match self {
            State::Offline => "offline",
            State::Initialising => "initialising",
            State::Idle => "idle",
            State::Listening => "listening",
            State::Thinking => "thinking",
            State::Speaking => "speaking",
            State::Sleeping => "sleeping",
            State::Muted => "muted",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Online,
    Offline,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Alfred,
    System,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Yes,
    No,
    Expired,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeState {
    Ready,
    Loading,
    Off,
    Unavailable,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VideoCmd {
    Pause,
    Resume,
    Stop,
    Seek(f64),
    SeekRel(f64),
    Volume(u8),
    Fullscreen,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playback {
    Loading,
    Playing,
    Paused,
    Stopped,
    Error,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MusicCmd {
    Play,
    Pause,
    Toggle,
    Next,
    Prev,
    Stop,
    Volume(u8),
}

events! {
    // ---- backend -> UI ----
    StateChanged { state: State },
    LinkStatus { link: Link, detail: String, retry_in_s: f64 },
    /// A non-final line replaces the previous non-final line of the same role.
    Transcript { role: Role, text: String, is_final: bool },
    Toast { text: String, level: Level },
    ShowContent { title: String, text: String },
    ShowImage { path: String, caption: String, index: usize, total: usize },
    CloseImage,
    ConfirmRequested { key: String, title: String, detail: String, timeout_s: f64 },
    ConfirmClosed { key: String, outcome: Outcome },
    /// After a Yes: the action has run.
    ConfirmDone { key: String, ok: bool },
    /// reason: "missing_key" | "invalid_key"
    NeedsSetup { reason: String },
    AudioStatus { input: String, output: String, ok: bool, detail: String },
    MicMuted { muted: bool },
    WakeStatus { status: WakeState },
    RemindersChanged { count: usize, next_text: String },
    FocusChanged { active: bool, label: String, ends_at: f64, paused: bool },
    WatchChanged { count: usize, summary: String },
    VideoRequested { url: String, title: String, start_s: f64, headers: Vec<(String, String)> },
    VideoCommand { cmd: VideoCmd },
    VideoState { state: Playback, title: String, position_s: f64, duration_s: f64 },
    MusicCommand { cmd: MusicCmd },
    MusicState { playing: bool, track: String, volume: u8 },
    /// qr_png: path of a PNG to display.
    PhonePairing { url: String, code: String, qr_png: String },
    PhoneLinked { linked: bool },
    ChatCleared,
    ConfigChanged { keys: Vec<String> },
    CrashReported { summary: String },
    ShuttingDown,
    /// Something to draw on the screen, over all apps.
    Marks { op: crate::marks::MarkOp },
    /// A tool is at work. title and step: what it is for and what it does now, only for a job of many
    /// steps, which StopJob can cancel. end: it is over, and how; step is then what it answered.
    Job { id: u64, name: String, title: String, step: Option<String>, end: Option<crate::job::JobEnd> },
    /// The parts of what a job does now, all of them each time one of them changes.
    JobParts { id: u64, parts: Vec<(String, crate::job::Part)> },
    /// The model that decides for a job now.
    JobModel { id: u64, model: String },
    /// Every model for a one-shot call is out of quota.
    QuotaUsedUp,
    EnrolVoiceProgress { step: u32, total: u32, message: String, done: bool, ok: bool },
    // ---- UI (or phone) -> backend ----
    /// source: "ui" | "phone" | "screen" (screen mode: about its picture, and never remembered)
    UserText { text: String, source: String },
    FileAttached { path: String },
    Interrupt,
    /// Cancels the job of this id.
    StopJob { id: u64 },
    SetMuted { muted: bool },
    ToggleAwake,
    PttHeld { down: bool },
    ConfirmAnswered { key: String, accepted: bool },
    ApiKeySaved,
    RetryRequested,
    EnrolVoiceRequested,
    PairPhoneRequested,
    /// Tray or dock asked for the window; the UI shows and focuses it.
    ShowWindow,
    OpenSettings,
    /// row: the permission something just failed for.
    OpenPermissions { row: Option<crate::platform::Perm> },
    OpenMemory,
    /// page: a name in the settings sheet's list of pages.
    OpenSettingsPage { page: String },
    /// Something tested what macOS allows: every permission with its state.
    PermissionsTested { rows: Vec<(crate::platform::Perm, crate::platform::Grant)> },
    /// The first-start guide, from its first step.
    OpenGuide,
    /// Alfred opened the page of the system settings that has the switch for this one, or asked a question
    /// that leads there.
    PermissionPage { which: crate::platform::Perm },
    /// A fresh conversation; what is remembered stays.
    NewChat,
    QuitRequested,
    // ---- screen mode and shortcuts ----
    /// A global shortcut other than the talk key.
    ShortcutPressed { which: crate::keys::Shortcut },
    /// The settings record a new shortcut: the registered ones let go meanwhile.
    RecordingShortcut { on: bool },
    /// The user drew around this place: a picture of it is wanted.
    ScreenMarked { at: crate::marks::Area },
    /// That picture; it goes to the model with the user's next words. None: there is none, or the user
    /// closed screen mode.
    ScreenCrop { crop: Option<crate::services::Capture> },
    /// Screen mode: the user types the question, so what the microphone hears is not it.
    ScreenTyping { on: bool },
    /// Settings: let me hear this voice.
    VoiceSampleRequested { voice: String },
}

pub type Handler = Arc<dyn Fn(&Event) + Send + Sync>;

type Table = Mutex<(u64, Vec<(u64, Vec<EventKind>, Handler)>)>;
#[derive(Clone, Default)]
pub struct Bus {
    table: Arc<Table>,
}

/// Unsubscribes when dropped. Keep it in the subscriber, or call forever().
#[must_use]
pub struct Subscription {
    f: Option<Box<dyn FnOnce() + Send + Sync>>,
}
impl Subscription {
    pub fn forever(mut self) {
        self.f = None;
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(f) = self.f.take() {
            f()
        }
    }
}

impl Bus {
    pub fn new() -> Self {
        Self::default()
    }
    /// The handler runs inline on the publisher's thread: hand off and return. No lock is held
    /// while handlers run, so a handler may publish or subscribe.
    pub fn subscribe(&self, kinds: &[EventKind], f: Handler) -> Subscription {
        let mut t = self.table.lock();
        t.0 += 1;
        let id = t.0;
        t.1.push((id, kinds.to_vec(), f));
        let table: Weak<Table> = Arc::downgrade(&self.table);
        Subscription {
            f: Some(Box::new(move || {
                if let Some(t) = table.upgrade() {
                    t.lock().1.retain(|(i, _, _)| *i != id);
                }
            })),
        }
    }
    /// Events copied into a channel; for loops that own a thread.
    pub fn channel(&self, kinds: &[EventKind]) -> (mpsc::Receiver<Event>, Subscription) {
        let (tx, rx) = mpsc::channel();
        (
            rx,
            self.subscribe(
                kinds,
                Arc::new(move |e| {
                    let _ = tx.send(e.clone());
                }),
            ),
        )
    }
    /// Any thread. A panicking handler is caught and logged; the others still run.
    pub fn publish(&self, event: Event) {
        let kind = event.kind();
        let to: Vec<Handler> = self
            .table
            .lock()
            .1
            .iter()
            .filter(|(_, k, _)| k.contains(&kind))
            .map(|(_, _, f)| f.clone())
            .collect();
        for f in to {
            if catch_unwind(AssertUnwindSafe(|| f(&event))).is_err() {
                log::error!("a handler of {kind:?} panicked");
            }
        }
    }
    pub fn has_subscribers(&self, kind: EventKind) -> bool {
        self.table.lock().1.iter().any(|(_, k, _)| k.contains(&kind))
    }
    pub fn toast(&self, text: impl Into<String>, level: Level) {
        self.publish(Event::Toast { text: text.into(), level });
    }
}

/// Audio levels 0..1, written by the audio threads and read by the orb. Lock-free.
#[derive(Default)]
pub struct Meter {
    mic: AtomicU32,
    out: AtomicU32,
    out_rms: AtomicU32,
}
impl Meter {
    pub fn mic(&self) -> f32 {
        f32::from_bits(self.mic.load(Ordering::Relaxed))
    }
    pub fn out(&self) -> f32 {
        f32::from_bits(self.out.load(Ordering::Relaxed))
    }
    pub fn set_mic(&self, v: f32) {
        self.mic.store(v.to_bits(), Ordering::Relaxed)
    }
    pub fn set_out(&self, v: f32) {
        self.out.store(v.to_bits(), Ordering::Relaxed)
    }
    /// The int16 RMS that leaves the speaker, which the level cuts off at 1.
    pub fn out_rms(&self) -> f32 {
        f32::from_bits(self.out_rms.load(Ordering::Relaxed))
    }
    pub fn set_out_rms(&self, v: f32) {
        self.out_rms.store(v.to_bits(), Ordering::Relaxed)
    }
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;

    #[test]
    fn delivers_by_kind_until_the_subscription_is_dropped() {
        let (bus, got) = (Bus::new(), Arc::new(Mutex::new(vec![])));
        assert!(!bus.has_subscribers(EventKind::Toast));
        let log = got.clone();
        let sub = bus.subscribe(&[EventKind::Toast], Arc::new(move |e| log.lock().push(e.clone())));
        let (rx, _keep) = bus.channel(&[EventKind::Toast, EventKind::Interrupt]);
        bus.toast("hello", Level::Info);
        bus.publish(Event::Interrupt);
        let hello = Event::Toast { text: "hello".into(), level: Level::Info };
        assert_eq!(*got.lock(), std::slice::from_ref(&hello));
        drop(sub);
        bus.toast("again", Level::Warn);
        assert_eq!(got.lock().len(), 1);
        let copied: Vec<_> = rx.try_iter().collect();
        assert_eq!((copied.len(), &copied[0], &copied[1]), (3, &hello, &Event::Interrupt));
    }

    #[test]
    fn a_handler_may_panic_publish_or_subscribe() {
        let (bus, inner) = (Bus::new(), Bus::new());
        bus.subscribe(&[EventKind::Interrupt], Arc::new(|_| panic!("handler broke"))).forever();
        let (again, probe) = (bus.clone(), inner.clone());
        bus.subscribe(
            &[EventKind::Interrupt],
            Arc::new(move |_| {
                again.subscribe(&[EventKind::ChatCleared], Arc::new(|_| {})).forever();
                again.publish(Event::ChatCleared);
                probe.toast("ran", Level::Info);
            }),
        )
        .forever();
        let (rx, _keep) = inner.channel(&[EventKind::Toast]);
        bus.publish(Event::Interrupt);
        assert!(rx.try_recv().is_ok() && bus.has_subscribers(EventKind::ChatCleared));
    }

    #[test]
    fn meter_holds_levels() {
        let m = Meter::default();
        m.set_mic(0.25);
        m.set_out(0.5);
        assert_eq!((m.mic(), m.out()), (0.25, 0.5));
    }
}
