//! The session task: one select loop that owns all state. This file has the loop, the connection
//! and the devices; `turn.rs` has the conversation and the commands.
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use alfred_core::bus::{Level, Link, Subscription};
use alfred_core::config::Config;
use alfred_core::link::{
    ClientMsg, ConnectFuture, LIVE_MODEL, LinkClosed, LinkConn, LinkSetup, ServerEvent, ToolCall,
};
use alfred_core::services::{Capture, PromptBuilder, Services};
use alfred_core::tool::Then;
use alfred_core::{Boot, Core, Event, Registry, State, Value};
use parking_lot::Mutex;
use tokio::sync::mpsc::{Receiver, UnboundedReceiver, UnboundedSender};

use crate::context::ContextFactory;
use crate::dispatch::{Dispatcher, Ticket, ToolReply};
use crate::gate::Gate;
use crate::out::{Out, Sent};
use crate::outbox::Outbox;
use crate::reconnect::{FailureKind, ReconnectPolicy, classify, quota_delay};
use crate::state::{Deadline, SendKind, Turn, TurnState};
use crate::turn::WAKE_WORD;
use crate::{Cmd, Snapshot};

/// 0.1 s of silence; the server drops sessions that are idle for about 2 minutes.
const KEEPALIVE_SAMPLES: usize = 1600;
type Incoming = Receiver<Result<ServerEvent, LinkClosed>>;

pub(crate) enum Phase {
    /// Waits for a key, a wake or the user. auth: only a new key helps.
    Idle {
        auth: bool,
    },
    Waiting {
        until: f64,
    },
    Connecting(ConnectFuture),
    Online,
}

/// A tool call the server waits for.
pub(crate) struct Call {
    pub serial: u64,
    pub call: ToolCall,
    pub ticket: Option<Ticket>,
    /// When the ticket is given up.
    pub due: f64,
    pub reply: Option<ToolReply>,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ByeStage {
    /// The goodbye was sent; the model has not begun to say it.
    Start,
    Finish,
    Summary,
}
pub(crate) struct Bye {
    pub stage: ByeStage,
    pub until: f64,
    /// The model's goodbye so far, to keep for the next time.
    pub clip: Option<Vec<i16>>,
}

enum Woke {
    Cmd(Cmd),
    Link(Option<Result<ServerEvent, LinkClosed>>),
    Connected(Result<LinkConn, LinkClosed>),
    Mic,
    Time,
}

pub(crate) struct Task {
    pub core: Arc<Core>,
    pub services: Arc<Services>,
    pub registry: Arc<Registry>,
    pub contexts: Arc<ContextFactory>,
    pub dispatcher: Arc<Dispatcher>,
    pub tx: UnboundedSender<Cmd>,
    cmds: UnboundedReceiver<Cmd>,
    bus_events: Option<Subscription>,
    pub snapshot: Arc<Mutex<Snapshot>>,
    pub ts: TurnState,
    pub gate: Arc<Gate>,
    pub out: Out,
    pub outbox: Outbox,
    pub policy: ReconnectPolicy,
    // connection
    pub phase: Phase,
    incoming: Option<Incoming>,
    /// Why the link ends; handled after the current event. The flag: we closed it.
    end: Option<(Option<LinkClosed>, bool)>,
    /// Closed on purpose after a long sleep.
    pub parked: bool,
    pub fresh: bool,
    pub key_saved: bool,
    /// The live model of the user that the server did not accept.
    pub refused_model: Option<String>,
    /// The feature tier went down for that model, not for the usual one.
    pub tier_lent: bool,
    /// He was told that the quota is used up.
    pub quota_told: bool,
    /// The resume handle: memory only, never on disk.
    pub handle: Option<String>,
    /// User text typed while the link was coming up.
    pub stash: Vec<ClientMsg>,
    pub go_away_at: Option<f64>,
    keepalive_at: Option<f64>,
    /// When he fell asleep, or was last told something in his sleep.
    pub slept_at: f64,
    // devices
    pub mic_open: bool,
    wake_on: bool,
    /// Speaking, and the user wants other media quiet.
    duck_wanted: bool,
    ducked: bool,
    pub duck_running: bool,
    // turn
    /// The user's and the model's line so far, and the last fragment of the latter.
    pub heard: String,
    pub said: String,
    pub last_fragment: String,
    pub calls: VecDeque<Call>,
    pub serial: u64,
    /// Answered already, and still at work.
    pub background: Vec<Ticket>,
    /// When to look whether what the user stopped has ended.
    pub stop_check: Option<f64>,
    /// A reply that began while the user was speaking, and since when it waits.
    pub held: Vec<ServerEvent>,
    pub held_from: f64,
    /// Words of the user came since then.
    pub held_words: bool,
    /// Since then what the model says is about something the user stopped.
    pub muted_at: f64,
    /// The user talked over him; without words until then it was his echo.
    pub barge_until: Option<f64>,
    pub barge_off: bool,
    /// The server is in the middle of a reply.
    pub server_turn: bool,
    /// The user stopped that reply: drop its rest.
    pub discard: bool,
    /// The last sign of that reply.
    pub discard_at: f64,
    pub then: Then,
    pub then_armed: bool,
    pub image: Option<(Vec<u8>, String)>,
    /// What the user drew around, until it was asked about or screen mode closed.
    pub crop: Option<Capture>,
    /// It went out with spoken words. It is kept: they may have been a noise.
    pub shown: bool,
    /// The question about it is being typed.
    pub typing: bool,
    /// The talk key or Ctrl+Space is down.
    pub talk_held: bool,
    /// This conversation, for the summary, and whether a line stays out of it.
    pub lines: Vec<(String, bool)>,
    /// The user's question about the screen, typed or spoken, and the reply to it are not for the memory.
    pub private: bool,
    /// That reply is over: what the user says next is not private.
    pub private_over: bool,
    /// Since then the conversation is about a late result, and the user has not spoken.
    pub telling: Option<f64>,
    pub summaries: u32,
    // shutdown
    pub bye: Option<Bye>,
    pub quit: bool,
    /// The app is already quitting; nobody needs to be asked.
    pub from_bus: bool,
}

async fn receive(link: &mut Option<Incoming>) -> Option<Result<ServerEvent, LinkClosed>> {
    match link {
        Some(link) => link.recv().await,
        None => std::future::pending().await,
    }
}
async fn connected(phase: &mut Phase) -> Result<LinkConn, LinkClosed> {
    match phase {
        Phase::Connecting(attempt) => attempt.await,
        _ => std::future::pending().await,
    }
}
/// Without a listener nothing could wake him by voice, so he must not fall asleep.
pub(crate) fn wake_enabled(config: &Config, services: &Services) -> bool {
    config.flag("wake_word_enabled") && services.wake.get().is_some()
}
fn failed(reason: &str) -> LinkClosed {
    LinkClosed { code: None, reason: reason.into() }
}

/// What a new conversation is opened with: tier 0, nothing to resume. `alfred --drill` sends the same.
/// `tools` and `missing` as Registry::live gives them.
pub fn live_setup(
    core: &Core,
    (tools, missing): (Vec<Value>, Vec<&str>),
    prompt: Option<Arc<dyn PromptBuilder>>,
    api_key: String,
) -> LinkSetup {
    let cfg = &core.config;
    LinkSetup {
        api_key,
        system_prompt: prompt.map(|p| p.build(&missing)).unwrap_or_default(),
        voice: cfg.voice_name(),
        model: LIVE_MODEL.into(),
        resume_handle: None,
        thinking: cfg.flag("thinking_enabled"),
        tier: 0,
        proactive_audio: cfg.flag("proactive_audio"),
        media_resolution: cfg.str("media_resolution"),
        turn_tuning: cfg.turn_tuning(),
        language: cfg.language().map(|(_, code)| code.into()),
        tools,
    }
}

impl Task {
    pub fn new(
        boot: Boot,
        tx: UnboundedSender<Cmd>,
        cmds: UnboundedReceiver<Cmd>,
        bus_events: Subscription,
    ) -> Self {
        let Boot { core, services, platform, confirm, registry, .. } = boot;
        let (registry, t) = (Arc::new(registry), core.tunables.clone());
        services.tools.set(registry.clone());
        let contexts = Arc::new(ContextFactory {
            core: core.clone(),
            services: services.clone(),
            platform,
            confirm,
            registry: registry.clone(),
            attached: Mutex::default(),
            private: false.into(),
            tx: tx.clone(),
        });
        let make = contexts.clone();
        let dispatcher = Dispatcher::new(
            registry.clone(),
            core.workers.clone(),
            &t,
            Box::new(move || make.make()),
            contexts.on_late(),
        );
        let ts = TurnState::new(t.clone(), wake_enabled(&core.config, &services));
        let ptt = core.config.flag("push_to_talk_enabled");
        let gate =
            Gate::new(t.clone(), core.clock.clone(), core.meter.clone(), services.wake.get(), ts.gate(), ptt);
        let snapshot = Snapshot {
            state: State::Offline,
            awake: ts.awake(),
            parked: false,
            busy: false,
            last_user: None,
        };
        Self {
            services,
            registry,
            contexts,
            dispatcher,
            tx,
            cmds,
            bus_events: Some(bus_events),
            snapshot: Arc::new(Mutex::new(snapshot)),
            ts,
            gate: Arc::new(gate),
            out: Out::default(),
            outbox: Outbox::default(),
            policy: ReconnectPolicy::new(t, Box::new(rand::random::<f64>)),
            phase: Phase::Idle { auth: false },
            incoming: None,
            end: None,
            parked: false,
            fresh: false,
            key_saved: false,
            refused_model: None,
            tier_lent: false,
            quota_told: false,
            handle: None,
            stash: vec![],
            go_away_at: None,
            keepalive_at: None,
            slept_at: core.clock.mono(),
            mic_open: false,
            wake_on: false,
            duck_wanted: false,
            ducked: false,
            duck_running: false,
            heard: String::new(),
            said: String::new(),
            last_fragment: String::new(),
            calls: VecDeque::new(),
            serial: 0,
            background: vec![],
            stop_check: None,
            held: vec![],
            held_from: 0.0,
            held_words: false,
            muted_at: f64::INFINITY,
            barge_until: None,
            barge_off: false,
            server_turn: false,
            discard: false,
            discard_at: 0.0,
            then: Then::Nothing,
            then_armed: false,
            image: None,
            crop: None,
            shown: false,
            typing: false,
            talk_held: false,
            lines: vec![],
            private: false,
            private_over: false,
            telling: None,
            summaries: 0,
            bye: None,
            quit: false,
            from_bus: false,
            core,
        }
    }

    pub fn now(&self) -> f64 {
        self.core.clock.mono()
    }

    // ---- the loop ----
    pub async fn run(mut self) {
        self.watch_setting();
        self.slept_at = self.now();
        if let Some(speaker) = self.services.audio_out.get() {
            speaker.open(); // devices open once and outlive every connection
            let tx = self.tx.clone();
            speaker.on_drained(Arc::new(move || {
                let _ = tx.send(Cmd::Drained);
            }));
        }
        self.core.bus.publish(Event::StateChanged { state: State::Offline });
        self.learn_kept();
        self.cycle();
        self.settle().await;
        while !self.quit {
            // At least one step of tokio's clock: a rounding error must not make this spin.
            let wait = self.next_deadline().map(|at| (at - self.now()).max(0.001));
            let timer = async {
                match wait.and_then(|s| Duration::try_from_secs_f64(s).ok()) {
                    Some(d) => tokio::time::sleep(d).await,
                    None => std::future::pending().await,
                }
            };
            // Commands first: a speaker that ran dry must be known before the next audio.
            let woke = tokio::select! {
                biased;
                Some(cmd) = self.cmds.recv() => Woke::Cmd(cmd),
                event = receive(&mut self.incoming) => Woke::Link(event),
                up = connected(&mut self.phase) => Woke::Connected(up),
                () = self.gate.ready.notified() => Woke::Mic,
                () = timer => Woke::Time,
            };
            match woke {
                Woke::Cmd(cmd) => self.command(cmd).await,
                Woke::Link(Some(Ok(event))) => self.on_event(event).await,
                Woke::Link(Some(Err(closed))) => self.end_link(Some(closed), false),
                Woke::Link(None) => self.end_link(None, false),
                Woke::Connected(Ok(link)) => self.on_connected(link).await,
                Woke::Connected(Err(closed)) => {
                    self.phase = Phase::Idle { auth: false };
                    self.end = Some((Some(closed), false));
                }
                Woke::Mic => self.pump_mic().await,
                Woke::Time => self.on_time().await,
            }
            self.settle().await;
        }
        self.finish().await;
    }

    /// After every event: what follows from it, until nothing does.
    async fn settle(&mut self) {
        loop {
            if let Some((closed, voluntary)) = self.end.take() {
                self.on_link_ended(closed, voluntary);
            }
            self.sync();
            if self.follow_up() {
                continue;
            }
            self.pump_outbox().await;
            if self.end.is_none() {
                return;
            }
        }
    }

    /// Gate, UI state, ducking, devices, snapshot.
    pub fn sync(&mut self) {
        self.gate.set(self.ts.gate());
        self.gate.set_connecting(matches!(self.phase, Phase::Connecting(_)));
        let state = self.ts.ui_state();
        let active = matches!(state, State::Listening | State::Thinking | State::Speaking);
        let new = Snapshot {
            state,
            awake: self.ts.awake(),
            parked: self.parked,
            busy: active || !self.calls.is_empty(),
            last_user: self.ts.last_user(),
        };
        let old = std::mem::replace(&mut *self.snapshot.lock(), new);
        if old.state != state {
            self.core.bus.publish(Event::StateChanged { state });
            self.duck_wanted = match state {
                State::Speaking => self.core.config.flag("suppress_other_media"),
                State::Listening => self.core.config.flag("duck_while_listening"),
                _ => false,
            };
        }
        self.duck();
        self.devices(self.ts.want_mic_open() && !self.quit);
    }

    /// Ducking may start a process, so it runs on a worker; one at a time, so that a slow duck
    /// can never finish after its restore.
    fn duck(&mut self) {
        let quiet = self.duck_wanted;
        if quiet == self.ducked || self.duck_running {
            return;
        }
        let Some(ducker) = self.services.ducker.get() else { return };
        self.ducked = quiet;
        self.duck_running = true;
        let tx = self.tx.clone();
        let job = move || {
            if quiet {
                ducker.duck()
            } else {
                ducker.restore()
            }
            let _ = tx.send(Cmd::DuckDone);
        };
        self.core.workers.spawn("duck", Box::new(job));
    }

    /// The mic is open only while wanted (closed, not ignored); the wake listener runs only
    /// while asleep.
    fn devices(&mut self, mic_on: bool) {
        let wake_on = mic_on && !self.ts.awake();
        if let Some(mic) = self.services.audio_in.get().filter(|_| mic_on != self.mic_open) {
            self.mic_open = mic_on;
            if mic_on {
                self.gate.reset();
                let gate = self.gate.clone();
                mic.open(Arc::new(move |pcm, level| gate.on_chunk(pcm, level)));
            } else {
                mic.close();
            }
        }
        if let Some(wake) = self.services.wake.get().filter(|_| wake_on != self.wake_on) {
            self.wake_on = wake_on;
            if wake_on {
                let tx = self.tx.clone();
                wake.start(Arc::new(move |_score| {
                    let _ = tx.send(Cmd::Wake(WAKE_WORD.into()));
                }));
            } else {
                wake.stop();
            }
        }
    }

    // ---- time ----
    /// The one time the loop must wake up without an event.
    fn next_deadline(&self) -> Option<f64> {
        let waiting = match self.phase {
            Phase::Waiting { until } => Some(until),
            _ => None,
        };
        let tools = self.calls.iter().filter(|c| c.reply.is_none()).map(|c| c.due);
        [
            self.ts.next_deadline(),
            self.keepalive_at,
            self.go_away_at,
            waiting,
            self.discard_ends(),
            self.held_ends(),
            self.barge_until,
            self.stop_check,
            self.outbox.held_until(self.now()),
            self.bye.as_ref().map(|b| b.until),
        ]
        .into_iter()
        .flatten()
        .chain(tools)
        .filter(|at| at.is_finite())
        .min_by(f64::total_cmp)
    }

    /// The end of a stopped reply can get lost; the next one must not be dropped for it.
    fn discard_ends(&self) -> Option<f64> {
        let waits = self.discard && self.calls.is_empty();
        waits.then(|| self.discard_at + self.core.tunables.stale_turn_s)
    }

    async fn on_time(&mut self) {
        let now = self.now();
        if self.discard_ends().is_some_and(|at| at <= now) {
            self.server_turn = false;
            self.discard = false;
        }
        if self.barge_until.is_some_and(|at| at <= now) {
            self.false_cut_in();
        }
        if self.stop_check.is_some_and(|at| at <= now) {
            self.check_stopped();
        }
        if self.held_ends().is_some_and(|at| at <= now) {
            self.end_hold(now).await;
        }
        for fired in self.ts.on_deadline(now) {
            match fired {
                Deadline::NoWords => self.no_words().await,
                Deadline::Sleep => self.slept("quiet"),
                Deadline::StaleTurn => {
                    self.server_turn = false;
                    self.discard = false;
                    self.then_armed = self.then != Then::Nothing;
                }
                _ => {}
            }
        }
        for call in self.calls.iter_mut().filter(|c| c.reply.is_none() && c.due <= now) {
            call.reply = call.ticket.as_ref().and_then(Ticket::give_up);
            call.due = f64::INFINITY; // without a reply it has just finished: ToolDone is on its way
            self.background.extend(call.ticket.take());
        }
        self.background.retain(Ticket::running);
        self.answer_calls().await;
        if self.go_away_at.is_some_and(|at| at <= now) {
            self.go_away();
        }
        if self.keepalive_at.is_some_and(|at| at <= now) {
            self.keepalive(now).await;
        }
        if matches!(self.phase, Phase::Waiting { until } if until <= now) {
            self.cycle();
        }
    }

    async fn keepalive(&mut self, now: f64) {
        let t = &self.core.tunables;
        // A prompt said to a sleeping Alfred can take a while: its work is not cut off.
        if !self.ts.awake() && self.ts.resting() && now - self.slept_at >= t.asleep_close_s {
            self.keepalive_at = None;
            self.parked = true; // a cheap resume on wake instead of an idle socket
            return self.end_link(None, true);
        }
        let mut next = self.out.last_send + t.keepalive_s;
        if next <= now {
            // Refused in a model turn, or while a stopped reply still streams: it waits a round.
            next = now + t.keepalive_s;
            let silence = [ClientMsg::Audio(vec![0; KEEPALIVE_SAMPLES]), ClientMsg::AudioEnd];
            if !self.discard {
                self.send(SendKind::Keepalive, silence).await;
            }
        }
        self.keepalive_at = Some(next);
    }

    // ---- connection ----
    /// Every send goes through here to `Out`. False when it was refused or the link is dead.
    pub async fn send(&mut self, kind: SendKind, msgs: impl IntoIterator<Item = ClientMsg>) -> bool {
        if self.end.is_some() {
            return false;
        }
        let now = self.now();
        let sent = self.out.send(&self.ts, now, kind, msgs).await;
        if sent == Sent::Stalled {
            self.end_link(Some(failed("sending timed out")), false);
        }
        sent == Sent::Yes
    }

    fn status(&self, link: Link, detail: &str, retry_in_s: f64) {
        self.core.bus.publish(Event::LinkStatus { link, detail: detail.into(), retry_in_s });
    }

    /// Connects when that is allowed now. Replaces an attempt that is still running.
    pub fn cycle(&mut self) {
        self.phase = Phase::Idle { auth: false };
        let key = self.core.config.api_key();
        if key.is_empty() {
            self.ts.on_disconnected(self.now()); // an attempt may have been running
            self.core.bus.publish(Event::NeedsSetup { reason: "missing_key".into() });
            return self.status(Link::Offline, "An API key is needed.", 0.0);
        }
        if self.parked {
            return;
        }
        let Some(factory) = self.services.link.get() else {
            return self.status(Link::Offline, "The live link is not available right now.", 0.0);
        };
        let now = self.now();
        self.policy.on_connect_attempt(now);
        self.ts.on_connecting(now);
        self.status(Link::Connecting, "", 0.0);
        let limit = Duration::from_secs_f64(self.core.tunables.connect_timeout_s);
        let build = self.setup(key);
        self.phase = Phase::Connecting(Box::pin(async move {
            // The prompt builder reads files.
            let setup = tokio::task::spawn_blocking(build).await;
            let setup = setup.map_err(|_| failed("the setup could not be built"))?;
            let up = tokio::time::timeout(limit, factory.connect(setup)).await;
            up.unwrap_or_else(|_| Err(failed("connecting timed out")))
        }));
    }

    /// The usual model keeps its features.
    pub fn return_tier(&mut self) {
        if std::mem::take(&mut self.tier_lent) {
            self.policy.tier = 0;
        }
    }
    /// The user's choice, unless the server refused it.
    fn live_model(&self) -> Option<String> {
        self.core.config.model("live").filter(|m| self.refused_model.as_ref() != Some(m))
    }
    fn setup(&self, api_key: String) -> impl FnOnce() -> LinkSetup + Send + 'static {
        let (core, registry, services) = (self.core.clone(), self.registry.clone(), self.services.clone());
        let (tier, resume_handle) = (self.policy.tier, self.handle.clone());
        let model = self.live_model().map_or(LIVE_MODEL.into(), |m| format!("models/{m}"));
        move || {
            let tools = registry.live(&core, &services);
            let base = live_setup(&core, tools, services.prompt.get(), api_key);
            LinkSetup { tier, resume_handle, model, ..base }
        }
    }

    async fn on_connected(&mut self, link: LinkConn) {
        let now = self.now();
        self.phase = Phase::Online;
        self.incoming = Some(link.rx);
        self.out.open(link.tx, now);
        self.keepalive_at = Some(now + self.core.tunables.keepalive_s);
        self.policy.on_connected(now);
        self.ts.on_connected(now);
        self.status(Link::Online, "", 0.0);
        for msg in std::mem::take(&mut self.stash) {
            if self.send(SendKind::UserText, [msg.clone()]).await {
                self.ts.on_user_speech(now); // his turn: a failed attempt may have cleared it
            } else {
                self.stash.push(msg);
            }
        }
        self.pump_mic().await; // what was said meanwhile
    }

    pub fn end_link(&mut self, closed: Option<LinkClosed>, voluntary: bool) {
        if matches!(self.phase, Phase::Online) && self.end.is_none() {
            self.end = Some((closed, voluntary));
        }
    }

    /// Clears what belonged to the connection and decides when to try again.
    fn on_link_ended(&mut self, closed: Option<LinkClosed>, voluntary: bool) {
        let now = self.now();
        self.out.close();
        self.incoming = None;
        self.keepalive_at = None;
        self.go_away_at = None;
        self.phase = Phase::Idle { auth: false };
        // The work goes on: its result is told later instead of being the reply to a dead call.
        let on_late = self.contexts.on_late();
        for c in self.calls.drain(..) {
            match (c.reply, c.ticket) {
                (Some(r), ticket) if r.result.is_some() && r.scheduling != Some("SILENT") => {
                    let private = ticket.is_some_and(|t| t.private());
                    on_late(&c.call.name, r.result.unwrap_or_default(), private);
                }
                (None, Some(ticket)) => {
                    drop(ticket.give_up());
                    self.background.push(ticket); // "stop" still reaches it
                }
                _ => {}
            }
        }
        self.held.clear();
        self.server_turn = false;
        self.discard = false;
        self.then_armed = self.then != Then::Nothing;
        self.finish_lines();
        self.ts.on_disconnected(now);
        if self.quit {
            return;
        }
        let mut kind = classify(closed.as_ref(), voluntary);
        if kind == FailureKind::ConfigRejected
            && !self.policy.lived(now)
            && let Some(model) = self.live_model()
        {
            if self.policy.tier == 0 {
                self.tier_lent = true; // it may only dislike a feature: once more with fewer
            } else {
                log::warn!("live.model_refused {model}");
                self.core
                    .bus
                    .toast(format!("{model} did not accept me, so I use my usual model."), Level::Warn);
                self.refused_model = Some(model);
                self.fresh = true; // the handle belongs to that model
                kind = FailureKind::ServerRefresh;
                self.return_tier();
            }
        }
        let mut d = self.policy.on_closed(kind, now);
        if kind == FailureKind::Quota {
            let asked = closed.as_ref().and_then(|c| quota_delay(&c.reason));
            d.delay_s = if d.offline_hold { d.delay_s } else { asked.unwrap_or(d.delay_s) };
            if !std::mem::replace(&mut self.quota_told, true) {
                let text =
                    "My Gemini quota is used up for now, so I cannot talk. I keep trying and will be back.";
                self.core.bus.toast(text, Level::Warn); // his voice is what is down
            }
        }
        let reason = closed.map_or("clean".into(), |c| format!("{:?} {}", c.code, c.reason));
        log::info!("link.closed kind={kind:?} retry_s={:.1} reason={reason}", d.delay_s);
        if std::mem::take(&mut self.fresh) || d.drop_handle {
            self.handle = None;
        }
        if d.needs_setup {
            self.key_saved = false; // stops instead of retrying
            self.phase = Phase::Idle { auth: true };
            self.core.bus.publish(Event::NeedsSetup { reason: "invalid_key".into() });
            return self.status(Link::Offline, "The API key was rejected.", 0.0);
        }
        let detail = match (self.parked, d.offline_hold) {
            (true, _) => "Asleep.",
            (_, true) => "Too many reconnects.",
            _ if kind == FailureKind::Quota => "The Gemini quota is used up.",
            _ => "Reconnecting.",
        };
        self.status(Link::Offline, detail, d.delay_s);
        if d.delay_s > 0.0 && !self.parked {
            self.phase = Phase::Waiting { until: now + d.delay_s };
        } else {
            self.cycle();
        }
    }

    /// The server is about to close: go first, with the resume handle.
    pub fn go_away(&mut self) {
        self.go_away_at = None;
        self.end_link(Some(LinkClosed { code: Some(1001), reason: "go_away".into() }), false);
    }
    /// It waits for the end of the current turn, as long as the time left allows.
    pub fn go_away_is_due(&self) -> bool {
        self.go_away_at.is_some() && self.ts.turn == Turn::Quiet && self.calls.is_empty()
    }

    /// Something changed that may allow a connection: a key, a wake, a click on Retry.
    pub fn nudge(&mut self) {
        match self.phase {
            Phase::Idle { auth } if !auth || self.key_saved => self.cycle(),
            Phase::Waiting { .. } => self.cycle(),
            _ => {}
        }
    }

    pub fn reconnect(&mut self, reason: &str, fresh: bool) {
        log::info!("reconnect ({reason}) fresh={fresh}");
        if matches!(self.phase, Phase::Online) {
            self.fresh |= fresh;
            return self.end_link(None, true);
        }
        if fresh {
            self.handle = None;
        }
        if matches!(self.phase, Phase::Connecting(_)) {
            self.cycle(); // the running attempt has the old settings
        }
    }

    // ---- the end ----
    async fn finish(mut self) {
        self.bus_events = None;
        if matches!(self.phase, Phase::Online) {
            self.on_link_ended(None, true);
        }
        self.sync(); // closes the mic and stops the wake listener
        if let Some(ducker) = self.services.ducker.get().filter(|_| self.ducked || self.duck_running) {
            let _ = tokio::task::spawn_blocking(move || ducker.restore()).await;
        }
        if !self.from_bus {
            log::info!("quit: the session ended itself (shutdown tool)");
            self.core.bus.publish(Event::QuitRequested); // nobody else drives the exit
        }
    }
}
