//! The conversation: turn state, reconnects, prompts and tool dispatch.
mod barge;
mod context;
mod dispatch;
mod gate;
mod goodbye;
mod out;
mod outbox;
mod reconnect;
mod session;
mod state;
mod stop;
mod tags;
mod turn;

use std::sync::Arc;

use alfred_core::bus::Subscription;
use alfred_core::services::{Capture, Prompt, SessionApi};
use alfred_core::time::Clock;
use alfred_core::{Boot, Event, EventKind, Res, State};
use parking_lot::Mutex;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use session::Task;
pub use session::live_setup;

/// Everything that reaches the session task from other threads.
pub(crate) enum Cmd {
    Say(Prompt),
    /// `shown` is the transcript line.
    UserText {
        text: String,
        shown: String,
        about_screen: bool,
    },
    /// What the user drew around; None takes it back.
    Crop(Option<Capture>),
    /// The question about it is being typed.
    Typing(bool),
    File(String),
    Image(Vec<u8>, String),
    Interrupt,
    Sleep(String),
    Wake(String),
    ToggleAwake,
    Mute(bool),
    Ptt(bool),
    Reconnect {
        reason: String,
        fresh: bool,
    },
    Retry {
        key_saved: bool,
    },
    Config(Vec<String>),
    ClearChat,
    Play(Vec<i16>),
    NewChat,
    Hold(f64),
    /// `own`: the session itself decided, so it asks the app to quit when it is done.
    Shutdown {
        own: bool,
    },
    QuitSeen,
    Drained,
    ToolDone(u64, dispatch::ToolReply),
    /// A result that missed its timeout, its turn or its connection. `private`: of a screen question.
    Late {
        name: String,
        result: alfred_core::ToolResult,
        private: bool,
    },
    DuckDone,
    SummaryDone,
}

/// What the getters of SessionApi read.
#[derive(Clone, Copy)]
pub(crate) struct Snapshot {
    pub state: State,
    pub awake: bool,
    /// The link was closed on purpose after a long sleep.
    pub parked: bool,
    pub busy: bool,
    pub last_user: Option<f64>,
}

pub struct Session {
    tx: UnboundedSender<Cmd>,
    snapshot: Arc<Mutex<Snapshot>>,
    clock: Arc<dyn Clock>,
    /// Taken by run().
    task: Mutex<Option<Task>>,
}

/// Builds the session from the finished Boot, fills services.session and subscribes to the
/// bus. The registry is frozen here. Starts nothing.
pub fn build(boot: Boot) -> Res<Arc<Session>> {
    let (tx, rx) = unbounded_channel();
    let bus = listen(&boot.core.bus, tx.clone());
    let (clock, services) = (boot.core.clock.clone(), boot.services.clone());
    let task = Task::new(boot, tx.clone(), rx, bus);
    let snapshot = task.snapshot.clone();
    let session = Arc::new(Session { tx, snapshot, clock, task: Mutex::new(Some(task)) });
    services.session.set(session.clone());
    Ok(session)
}

fn listen(bus: &alfred_core::Bus, tx: UnboundedSender<Cmd>) -> Subscription {
    let kinds = [
        EventKind::UserText,
        EventKind::FileAttached,
        EventKind::Interrupt,
        EventKind::SetMuted,
        EventKind::ToggleAwake,
        EventKind::PttHeld,
        EventKind::ApiKeySaved,
        EventKind::RetryRequested,
        EventKind::ConfigChanged,
        EventKind::ShuttingDown,
        EventKind::QuitRequested,
        EventKind::ScreenCrop,
        EventKind::ScreenTyping,
        EventKind::NewChat,
    ];
    bus.subscribe(
        &kinds,
        Arc::new(move |event| {
            let cmd = match event {
                Event::UserText { text, source } => Cmd::UserText {
                    text: text.clone(),
                    shown: text.clone(),
                    about_screen: source == "screen",
                },
                Event::ScreenCrop { crop } => Cmd::Crop(crop.clone()),
                Event::ScreenTyping { on } => Cmd::Typing(*on),
                Event::FileAttached { path } => Cmd::File(path.clone()),
                Event::Interrupt => Cmd::Interrupt,
                Event::SetMuted { muted } => Cmd::Mute(*muted),
                Event::ToggleAwake => Cmd::ToggleAwake,
                Event::PttHeld { down } => Cmd::Ptt(*down),
                Event::ApiKeySaved => Cmd::Retry { key_saved: true },
                Event::RetryRequested => Cmd::Retry { key_saved: false },
                Event::ConfigChanged { keys } => Cmd::Config(keys.clone()),
                Event::ShuttingDown => Cmd::Shutdown { own: false },
                Event::QuitRequested => Cmd::QuitSeen,
                Event::NewChat => Cmd::NewChat,
                _ => return,
            };
            let _ = tx.send(cmd); // fails only after the session ended
        }),
    )
}

impl Session {
    /// Runs until the shutdown is finished; spawned on the runtime by the bin crate.
    /// Publishes QuitRequested itself when the shutdown_alfred tool ended it.
    pub async fn run(self: Arc<Self>) {
        let task = self.task.lock().take();
        match task {
            Some(task) => task.run().await,
            None => log::error!("the session was started twice"),
        }
    }
    fn post(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd); // fails only after the session ended
    }
}

impl SessionApi for Session {
    fn say(&self, prompt: Prompt) {
        self.post(Cmd::Say(prompt));
    }
    fn send_user_text(&self, text: &str, _source: &str) {
        self.post(Cmd::UserText { text: text.into(), shown: text.into(), about_screen: false });
    }
    fn send_image(&self, jpeg: Vec<u8>, note: &str) {
        self.post(Cmd::Image(jpeg, note.into()));
    }
    fn interrupt(&self) {
        self.post(Cmd::Interrupt);
    }
    fn sleep(&self, reason: &str) {
        self.post(Cmd::Sleep(reason.into()));
    }
    fn wake(&self, reason: &str) {
        self.post(Cmd::Wake(reason.into()));
    }
    fn reconnect(&self, reason: &str, fresh: bool) {
        self.post(Cmd::Reconnect { reason: reason.into(), fresh });
    }
    fn request_shutdown(&self) {
        self.post(Cmd::Shutdown { own: true });
    }
    fn clear_chat(&self) {
        self.post(Cmd::ClearChat);
    }
    fn state(&self) -> State {
        self.snapshot.lock().state
    }
    fn is_offline(&self) -> bool {
        let now = self.snapshot.lock();
        now.state == State::Offline && !now.parked
    }
    fn is_awake(&self) -> bool {
        self.snapshot.lock().awake
    }
    fn is_busy(&self) -> bool {
        self.snapshot.lock().busy
    }
    fn play(&self, pcm: Vec<i16>) {
        self.post(Cmd::Play(pcm));
    }
    fn seconds_since_user(&self) -> f64 {
        let (now, last) = (self.clock.mono(), self.snapshot.lock().last_user);
        last.map_or(0.0, |at| (now - at).max(0.0))
    }
    fn hold_prompts(&self, seconds: f64) {
        self.post(Cmd::Hold(seconds));
    }
}
