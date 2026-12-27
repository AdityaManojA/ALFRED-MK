//! Turn and presence. Pure: no clock, no thread, no I/O. Every method takes `now` (monotonic
//! seconds); the session arms one timer for `next_deadline`.
use alfred_core::{State, Tunables};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Drop,
    Wake,
    /// Kept, not sent: the user may be talking over him.
    Watch,
    Send,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendKind {
    MicAudio,
    UserText,
    AppPrompt,
    ToolResponse,
    Keepalive,
    Image,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    Quiet,
    User,
    Model,
    Tool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deadline {
    EchoOver,
    HoldOver,
    PromptCap,
    StaleTurn,
    /// The sound that opened the user's turn had no words in it, or they stopped coming.
    NoWords,
    Sleep,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Net {
    Offline,
    Connecting,
    Online,
}

/// What the audio thread needs to know, copied out of a mutex for every block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GateView {
    pub muted: bool,
    pub awake: bool,
    pub wake_enabled: bool,
    pub model_turn: bool,
    /// Listen for the user talking over his voice.
    pub watch: bool,
    /// The user cut in: only the device's own delay is left of his voice.
    pub cut: bool,
    pub echo_until: f64,
    pub hold_until: f64,
}
impl GateView {
    pub fn verdict(&self, now: f64) -> Verdict {
        if self.muted {
            Verdict::Drop
        } else if !self.awake {
            if self.wake_enabled { Verdict::Wake } else { Verdict::Drop }
        } else if self.model_turn && self.watch || !self.model_turn && self.cut && now < self.echo_until {
            Verdict::Watch
        } else if self.model_turn || now < self.echo_until || now < self.hold_until {
            Verdict::Drop
        } else {
            Verdict::Send
        }
    }
}

pub struct TurnState {
    t: Tunables,
    /// Bumped only by real user input, and by a job the user put on the schedule.
    pub epoch: u64,
    pub turn: Turn,
    net: Net,
    wake_enabled: bool,
    awake: bool,
    muted: bool,
    /// The user holds the microphone open: he does not fall asleep under it.
    held: bool,
    /// The setting that lets the user talk over him.
    watch: bool,
    /// The last turn ended because the user cut in.
    cut: bool,
    /// Sound opened the user's turn then, and whether it is loud enough to be nothing but speech.
    sound_at: Option<f64>,
    clear: bool,
    /// When the last words of the user came.
    words_at: f64,
    /// Model audio reached the speaker this turn.
    audio: bool,
    /// (when, output latency): the speaker ran dry before the turn completed.
    drained: Option<(f64, f64)>,
    /// The server is done, the speaker still plays.
    draining: bool,
    /// The turn is complete and nothing has asked for another reply: more text is its late tail.
    reply_over: bool,
    /// Tool calls not yet answered.
    tools: usize,
    /// A tool response was the last thing that happened.
    after_tool: bool,
    /// This user turn already bumped the epoch.
    heard: bool,
    /// An app prompt is in flight since then.
    prompt_at: Option<f64>,
    prompt_tools: bool,
    echo_until: f64,
    echo_armed: bool,
    hold_until: f64,
    hold_armed: bool,
    holdoff_until: f64,
    last_user: Option<f64>,
    last_speech: f64,
    /// Last sign of life in the current turn.
    last_event: f64,
    quiet_since: f64,
}

impl TurnState {
    /// With a wake word he starts asleep.
    pub fn new(t: Tunables, wake_enabled: bool) -> Self {
        Self {
            t,
            epoch: 0,
            turn: Turn::Quiet,
            net: Net::Offline,
            wake_enabled,
            awake: !wake_enabled,
            muted: false,
            held: false,
            watch: false,
            cut: false,
            sound_at: None,
            clear: false,
            words_at: 0.0,
            audio: false,
            drained: None,
            draining: false,
            reply_over: false,
            tools: 0,
            after_tool: false,
            heard: false,
            prompt_at: None,
            prompt_tools: true,
            echo_until: 0.0,
            echo_armed: false,
            hold_until: 0.0,
            hold_armed: false,
            holdoff_until: 0.0,
            last_user: None,
            last_speech: f64::NEG_INFINITY,
            last_event: 0.0,
            quiet_since: 0.0,
        }
    }

    // ---- connection ----
    pub fn on_connecting(&mut self, now: f64) {
        self.net = Net::Connecting;
        self.last_user.get_or_insert(now); // count silence from boot
    }
    pub fn on_connected(&mut self, now: f64) {
        self.net = Net::Online;
        self.reply_over = false;
        self.quiet_since = now;
        self.last_user.get_or_insert(now);
    }
    /// Clears the turn, keeps presence and epoch. Audio already queued keeps the gate shut until
    /// the speaker drains.
    pub fn on_disconnected(&mut self, now: f64) {
        self.net = Net::Offline;
        self.tools = 0;
        self.clear_hold();
        if self.turn == Turn::User {
            self.end_turn(now, None)
        } else {
            self.model_stopped(now)
        }
        self.clear_prompt();
    }

    // ---- user ----
    pub fn on_user_speech(&mut self, now: f64) {
        self.last_user = Some(now);
        self.last_speech = now;
        if self.awake && !self.muted && !self.model_turn() {
            self.turn = Turn::User;
            self.reply_over = false;
            self.last_event = now;
            self.clear_hold();
        }
    }
    /// Sound from the microphone made this the user's turn, and its words have to follow.
    /// `clear`: this loud can only be speech, so the wait for them is long.
    pub fn on_sound(&mut self, now: f64, clear: bool) {
        if self.turn == Turn::User {
            self.sound_at.get_or_insert(now);
            self.clear |= clear;
        }
    }
    pub fn on_user_speech_end(&mut self, now: f64) {
        self.hold_until = now + self.t.reply_hold_s;
        self.hold_armed = true;
        if self.turn == Turn::User {
            self.last_event = now;
        }
    }
    pub fn on_user_transcript(&mut self, now: f64) {
        self.reply_over = false;
        self.last_user = Some(now);
        self.words_at = now;
        if !self.heard {
            self.heard = true;
            self.epoch += 1;
            self.prompt_tools = true; // a real request may use tools again
        }
        if self.awake && self.turn == Turn::Quiet {
            self.turn = Turn::User;
            self.last_event = now;
        }
    }
    pub fn on_user_text(&mut self, now: f64) {
        self.on_interrupted(now); // typed text cuts the model off
        self.reply_over = false;
        self.epoch += 1;
        self.heard = true;
        self.prompt_tools = true;
        self.last_user = Some(now);
        self.words_at = now;
        self.last_event = now;
        self.wake(now);
        self.turn = Turn::User;
    }

    // ---- model ----
    pub fn on_model_audio(&mut self, now: f64) {
        self.on_model_text(now);
        self.audio = true;
        self.drained = None;
    }
    pub fn on_model_text(&mut self, now: f64) {
        if self.turn != Turn::Tool {
            self.turn = Turn::Model;
        }
        self.draining = false;
        self.reply_over = false;
        self.after_tool = false;
        self.last_event = now;
        self.clear_hold();
    }
    pub fn on_tool_calls(&mut self, n: usize, now: f64) {
        self.on_model_text(now);
        self.tools += n;
        if self.tools > 0 {
            self.turn = Turn::Tool;
        }
    }
    /// Once per call, answered or cancelled.
    pub fn on_tool_done(&mut self, now: f64) {
        self.tools = self.tools.saturating_sub(1);
        self.after_tool = true;
        self.reply_over = false;
        self.last_event = now;
        if self.tools == 0 && self.turn == Turn::Tool {
            self.turn = Turn::Model;
        }
    }
    pub fn on_interrupted(&mut self, now: f64) {
        // Outside a model turn this is the server's echo of our own interrupt.
        if self.model_turn() {
            let tail = self.audio.then_some(now + self.t.out_latency_s + self.t.echo_tail_s);
            self.end_turn(now, tail);
        }
    }
    /// The user talks over him: his voice is flushed, and what the microphone hears during the
    /// device's own delay is kept for afterwards.
    pub fn on_barge_in(&mut self, now: f64) {
        if self.model_turn() {
            let tail = self.audio.then_some(now + self.t.out_latency_s);
            self.end_turn(now, tail);
            self.cut = true;
        } else if now < self.echo_until {
            self.echo_until = self.echo_until.min(now + self.t.out_latency_s); // his last words still fade
            self.cut = true;
        }
    }
    pub fn on_turn_done(&mut self, now: f64) {
        // Not after a tool response or in the user's turn: a new reply is still to come.
        let waits = self.after_tool || self.turn == Turn::User;
        self.reply_over = !waits && (self.model_turn() || self.prompt_at.is_none());
        if !self.model_turn() {
            self.clear_prompt(); // turn complete for a turn we already left
        } else if self.tools > 0 {
            self.last_event = now; // the replies to these calls start another turn
        } else {
            self.model_stopped(now);
        }
    }
    pub fn on_drained(&mut self, now: f64, out_latency_s: f64) {
        if self.draining {
            self.end_turn(now, Some(now + out_latency_s + self.t.echo_tail_s));
        } else if self.audio {
            self.drained = Some((now, out_latency_s));
            self.last_event = now; // the wait for the rest of the turn starts here
        }
    }
    pub fn on_prompt_sent(&mut self, now: f64, tools_allowed: bool) {
        self.prompt_at = Some(now);
        self.reply_over = false;
        self.prompt_tools = tools_allowed;
    }

    // ---- presence ----
    /// False when already asleep.
    pub fn sleep(&mut self) -> bool {
        std::mem::replace(&mut self.awake, false)
    }
    pub fn wake(&mut self, now: f64) -> bool {
        if self.awake {
            return false;
        }
        self.awake = true;
        self.holdoff_until = now + self.t.wake_holdoff_s;
        self.quiet_since = now;
        true
    }
    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
    }
    pub fn set_watch(&mut self, on: bool) {
        self.watch = on;
    }
    pub fn set_held(&mut self, held: bool, now: f64) {
        if self.held && !held {
            self.quiet_since = self.quiet_since.max(now);
        }
        self.held = held;
    }
    pub fn set_wake_enabled(&mut self, on: bool) {
        self.wake_enabled = on;
        if !on {
            self.awake = true; // nothing could wake him by voice otherwise
        }
    }

    // ---- queries ----
    pub fn ui_state(&self) -> State {
        match self.net {
            Net::Offline => return State::Offline,
            Net::Connecting => return State::Initialising,
            Net::Online => {}
        }
        if self.muted {
            State::Muted
        } else if !self.awake {
            State::Sleeping
        } else if self.model_turn() {
            let speaking = self.audio && self.drained.is_none() && self.turn != Turn::Tool;
            if speaking { State::Speaking } else { State::Thinking }
        } else if self.turn == Turn::User {
            State::Listening
        } else {
            State::Idle
        }
    }
    pub fn gate(&self) -> GateView {
        GateView {
            muted: self.muted,
            awake: self.awake,
            wake_enabled: self.wake_enabled,
            model_turn: self.model_turn(),
            watch: self.watch && self.audio,
            cut: self.cut,
            echo_until: self.echo_until,
            hold_until: self.hold_until,
        }
    }
    /// The send table (ARCHITECTURE 7.3). Whether a tool call is still live, and the 20 s since
    /// the last send for Keepalive, are the session's to check: it owns those facts.
    pub fn may_send(&self, kind: SendKind, now: f64) -> bool {
        self.net == Net::Online
            && match kind {
                SendKind::MicAudio => self.gate().verdict(now) == Verdict::Send,
                SendKind::AppPrompt => self.foreground_idle(now),
                SendKind::Keepalive => self.turn == Turn::Quiet,
                SendKind::Image => self.after_tool || self.foreground_idle(now),
                SendKind::UserText | SendKind::ToolResponse => true,
            }
    }
    /// Presence is not checked here: Outbox::pop_ready decides that per prompt.
    fn foreground_idle(&self, now: f64) -> bool {
        self.net == Net::Online
            && self.resting()
            && now >= self.echo_until
            && now - self.last_speech >= self.t.user_quiet_s
    }
    /// No turn, no open tool call and no prompt waiting for its reply.
    pub fn resting(&self) -> bool {
        self.turn == Turn::Quiet && self.tools == 0 && self.prompt_at.is_none()
    }
    /// False during the turn of a prompt that may not use tools.
    pub fn tools_allowed(&self) -> bool {
        self.prompt_tools
    }
    pub fn model_turn(&self) -> bool {
        matches!(self.turn, Turn::Model | Turn::Tool)
    }
    /// When a loud block last came in.
    pub fn last_speech(&self) -> f64 {
        self.last_speech
    }
    pub fn reply_over(&self) -> bool {
        self.reply_over
    }
    pub fn awake(&self) -> bool {
        self.awake
    }
    /// False when muted, or asleep with the wake word off.
    pub fn want_mic_open(&self) -> bool {
        !self.muted && (self.awake || self.wake_enabled)
    }
    pub fn last_user(&self) -> Option<f64> {
        self.last_user
    }
    /// The single next time `on_deadline` must run; may already be in the past.
    pub fn next_deadline(&self) -> Option<f64> {
        self.deadlines().into_iter().map(|d| d.0).min_by(f64::total_cmp)
    }
    /// Applies everything that is due. Sleep has already put him to sleep.
    pub fn on_deadline(&mut self, now: f64) -> Vec<Deadline> {
        let mut due = self.deadlines();
        due.retain(|d| d.0 <= now);
        due.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, what) in &due {
            match what {
                Deadline::EchoOver => self.echo_armed = false,
                Deadline::HoldOver => self.hold_armed = false,
                Deadline::PromptCap => self.clear_prompt(),
                Deadline::StaleTurn => {
                    let quiet = now - self.last_event;
                    log::warn!("stale {:?} turn ended after {quiet:.1} s without an event", self.turn);
                    self.tools = 0;
                    self.end_turn(now, None);
                }
                Deadline::NoWords => self.end_turn(now, None),
                Deadline::Sleep => self.awake = false,
            }
        }
        due.into_iter().map(|d| d.1).collect()
    }

    // ---- internals ----
    fn clear_hold(&mut self) {
        self.hold_until = 0.0;
        self.hold_armed = false;
    }
    fn clear_prompt(&mut self) {
        self.prompt_at = None;
        self.prompt_tools = true;
    }
    /// The server will send no more of this turn; it ends when the speaker is dry.
    fn model_stopped(&mut self, now: f64) {
        match self.drained {
            Some((at, latency)) => self.end_turn(now, Some(at + latency + self.t.echo_tail_s)),
            None if self.audio => {
                self.turn = Turn::Model;
                self.draining = true;
                self.last_event = now;
            }
            None => self.end_turn(now, None),
        }
    }
    fn end_turn(&mut self, now: f64, echo_until: Option<f64>) {
        self.turn = Turn::Quiet;
        self.audio = false;
        self.draining = false;
        self.after_tool = false;
        self.heard = false;
        self.cut = false;
        self.sound_at = None;
        self.clear = false;
        self.drained = None;
        self.clear_prompt();
        self.quiet_since = now;
        if let Some(until) = echo_until.filter(|u| *u > now.max(self.echo_until)) {
            self.echo_until = until;
            self.echo_armed = true;
        }
    }
    fn deadlines(&self) -> Vec<(f64, Deadline)> {
        let (t, mut out) = (&self.t, vec![]);
        if self.echo_armed {
            out.push((self.echo_until, Deadline::EchoOver));
        }
        if self.hold_armed {
            out.push((self.hold_until, Deadline::HoldOver));
        }
        if let Some(at) = self.prompt_at {
            out.push((at + t.prompt_turn_cap_s, Deadline::PromptCap));
        }
        if self.turn != Turn::Quiet {
            // A full speaker queue is legitimate silence, whether or not the server is done.
            let playing = if self.audio && self.drained.is_none() { t.out_queue_s } else { 0.0 };
            // The dispatcher answers within this time.
            let tool = if self.turn == Turn::Tool { t.tool_timeout_s } else { 0.0 };
            out.push((self.last_event + playing.max(tool) + t.stale_turn_s, Deadline::StaleTurn));
            if let Some(at) = self.sound_at.filter(|_| self.turn == Turn::User && !self.held) {
                let end = match (self.heard, self.clear) {
                    (true, _) => {
                        (at.max(self.words_at) + t.utterance_cap_s).min(at + 4.0 * t.utterance_cap_s)
                    }
                    (false, true) => at + t.no_words_loud_s,
                    (false, false) => at + t.no_words_s,
                };
                out.push((end, Deadline::NoWords));
            }
        } else if self.awake && self.wake_enabled && !self.held && self.prompt_at.is_none() {
            let quiet = self.quiet_since + t.auto_sleep_s;
            out.push((quiet.max(self.holdoff_until).max(self.echo_until), Deadline::Sleep));
        }
        out
    }
}

#[cfg(test)]
mod tests;
