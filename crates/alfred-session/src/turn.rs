//! The conversation: mic blocks, server events, tool replies, app prompts, commands, goodbye.
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use alfred_core::bus::{Level, Role};
use alfred_core::link::{ClientMsg, ServerEvent, ToolCall};
use alfred_core::logging::chat;
use alfred_core::services::Prompt;
use alfred_core::store::atomic_write;
use alfred_core::text::{pcm_bytes, pcm_from_bytes};
use alfred_core::tool::Then;
use alfred_core::{Event, ToolResult};

use crate::Cmd;
use crate::dispatch::{Started, ToolReply};
use crate::gate::Block;
use crate::outbox::{LATE, wire_text};
use crate::session::{Bye, ByeStage, Call, Phase, Task, wake_enabled};
use crate::state::{SendKind, Turn};
use crate::tags::untagged;

const RECONNECT_KEYS: [&str; 14] = [
    "voice_name",
    "thinking_enabled",
    "proactive_audio",
    "media_resolution",
    "turn_tuning",
    "assistant_name",
    "user_name",
    "language",
    "model_live",
    "notes_folder",
    "notes_raw",
    "notes_context",
    "notes_research",
    "notes_projects",
];
pub(crate) const WAKE_WORD: &str = "wake word";
const DREW: &str =
    "The user drew around this part of their screen and asks about it. Do not save it to memory.";
const NOT_SAVED: &str = "Not saved: screen questions are not remembered.";
/// What the model may still call by itself after a late result. That text can come from a web page or
/// a mail, so whatever acts, sends, saves or opens needs a word from the user first.
const READS: [&str; 9] = [
    "air_quality",
    "calculate",
    "convert_currency",
    "news_brief",
    "quick_translate",
    "recall_memory",
    "weather_report",
    "web_search",
    "world_clock",
];
const ASK_FIRST: &str =
    "Not run. Tell the user the result first; if their request needs this step too, ask whether to go on.";
const GOODBYE: &str = "Goodbye. You are shutting down now.";

impl Task {
    // ---- mic ----
    pub async fn pump_mic(&mut self) {
        if matches!(self.phase, Phase::Connecting(_)) {
            return; // it waits in the gate until the link is up
        }
        for block in self.gate.take() {
            let now = self.now();
            match block {
                Block::Audio { pcm, loud } => {
                    if loud {
                        self.ts.on_user_speech(now);
                        self.ts.on_sound(now, self.gate.is_clear());
                        if self.barge_until.is_some() {
                            // The words may come only when he is done.
                            self.barge_until = Some(now + self.core.tunables.barge_words_s);
                        }
                        if !self.shown
                            && !self.typing
                            && let Some(frame) = self.crop.as_ref().map(|c| ClientMsg::Frame(c.jpeg.clone()))
                        {
                            // Refused when the gate is shut or the link is down: the next words try again.
                            self.shown = self.send(SendKind::MicAudio, [frame]).await;
                            if self.shown {
                                self.about_picture();
                            }
                        }
                    }
                    self.send(SendKind::MicAudio, [ClientMsg::Audio(pcm)]).await;
                }
                Block::End => {
                    self.send(SendKind::MicAudio, [ClientMsg::AudioEnd]).await;
                    self.ts.on_user_speech_end(now);
                }
                Block::CutIn => self.on_cut_in().await,
            }
        }
    }

    // ---- server events ----
    pub async fn on_event(&mut self, event: ServerEvent) {
        self.heard_stop(&event).await;
        if matches!(event, ServerEvent::Interrupted) {
            self.held.clear(); // the server heard the user go on
        }
        if !self.hold_reply(&event) {
            if matches!(event, ServerEvent::ToolCalls(_)) && !self.held.is_empty() {
                for event in std::mem::take(&mut self.held) {
                    self.handle(event).await; // what he said before the call comes before it
                }
            }
            self.handle(event).await;
        }
        self.judge_hold().await;
    }
    pub async fn handle(&mut self, event: ServerEvent) {
        let now = self.now();
        match event {
            // The tail of a reply the user stopped.
            ServerEvent::Audio(_) | ServerEvent::OutputText(_) if self.discard => self.discard_at = now,
            ServerEvent::Audio(pcm) => {
                if let Some(clip) = self.bye.as_mut().and_then(|b| b.clip.as_mut()) {
                    clip.extend(&pcm);
                }
                self.model_output();
                let silent = self.core.config.flag("text_only");
                match self.services.audio_out.get().filter(|_| !silent) {
                    None => self.ts.on_model_text(now),
                    Some(speaker) => {
                        self.ts.on_model_audio(now);
                        self.sync(); // the mic gate shuts before any sound comes out
                        speaker.play(&pcm);
                    }
                }
            }
            ServerEvent::OutputText(text) if self.ts.reply_over() => self.late_text(&text),
            ServerEvent::OutputText(text) => {
                self.model_output();
                self.ts.on_model_text(now);
                // The API sends the end of the transcript again across the turns of one reply.
                let again =
                    text == self.last_fragment || (text.chars().count() >= 12 && self.said.contains(&text));
                if !again {
                    self.said += &text;
                    let said = untagged(&self.said).trim();
                    if !said.is_empty() {
                        self.transcript(Role::Alfred, said, false);
                    }
                }
                self.last_fragment = text;
            }
            ServerEvent::InputText(text) => {
                self.drop_goodbye(); // it may be a reply to this
                if self.shown && self.crop.is_some() {
                    self.about_picture(); // screen mode is still open: one more question about it
                } else if self.private && self.private_over {
                    // One that trails the question says nothing about the reply to it.
                    self.finish_lines(); // the rest of a stopped reply is still private
                    self.private = false;
                }
                if self.ts.last_speech() > self.muted_at {
                    // New words since the stop: the reply to them is wanted.
                    (self.discard, self.server_turn) = (false, false);
                    self.muted_at = f64::INFINITY;
                }
                if self.telling.is_some_and(|at| self.ts.last_speech() > at) {
                    self.telling = None;
                }
                self.held_words = true;
                self.barge_until = None;
                self.ts.on_user_transcript(now);
                self.heard += &text;
                self.transcript(Role::User, self.heard.trim(), false);
            }
            ServerEvent::ToolCalls(calls) => {
                self.model_output();
                self.ts.on_tool_calls(calls.len(), now);
                for call in calls {
                    self.start_call(call, now);
                }
                self.answer_calls().await;
            }
            ServerEvent::ToolCancel(ids) => {
                let ts = &mut self.ts;
                self.calls.retain(|c| {
                    let keep = !ids.contains(&c.call.id);
                    if !keep {
                        ts.on_tool_done(now); // it is never answered
                        if let Some(ticket) = &c.ticket {
                            ticket.cancel();
                        }
                    }
                    keep
                });
                self.answer_calls().await;
            }
            ServerEvent::Interrupted => {
                self.drop_goodbye();
                self.interrupt();
                self.discard = false; // what follows belongs to the next turn
            }
            ServerEvent::TurnDone => {
                self.keep_goodbye();
                self.server_turn = false;
                self.discard = false;
                self.quota_told = false;
                self.then_armed = self.then != Then::Nothing;
                self.finish_lines();
                self.ts.on_turn_done(now);
                self.private_over |= self.ts.reply_over();
            }
            ServerEvent::Resumable(handle) => self.handle = Some(handle),
            ServerEvent::GoAway { time_left_s } => {
                log::info!("link.go_away left_s={time_left_s:.1}");
                self.go_away_at = Some(now + (time_left_s - 1.0).max(0.0));
            }
            ServerEvent::GenerationDone => {}
        }
    }

    /// The first model output of a turn closes the user's line.
    pub fn model_output(&mut self) {
        self.server_turn = true;
        let heard = std::mem::take(&mut self.heard);
        self.line(Role::User, &heard);
    }
    pub fn finish_lines(&mut self) {
        let (heard, said) = (std::mem::take(&mut self.heard), std::mem::take(&mut self.said));
        self.line(Role::User, &heard);
        self.line(Role::Alfred, untagged(&said));
        self.last_fragment.clear();
    }
    /// The model has the picture, and what is said now is about it: as private as a typed question.
    fn about_picture(&mut self) {
        if self.private && !self.private_over {
            return;
        }
        let said = std::mem::take(&mut self.said); // of the reply before it
        self.line(Role::Alfred, untagged(&said));
        self.last_fragment.clear();
        (self.private, self.private_over) = (true, false);
    }
    /// Transcripts can trail the end of their turn: this extends the finished line and opens no
    /// turn, because no second TurnDone would close it.
    fn late_text(&mut self, text: &str) {
        let who = format!("{}: ", self.core.config.assistant_name());
        let said = self.lines.last().and_then(|l| l.0.strip_prefix(&who)).unwrap_or_default().to_owned();
        if said.ends_with(text.trim()) || (text.chars().count() >= 12 && said.contains(text)) {
            return; // sent again
        }
        if !said.is_empty() {
            self.lines.pop();
        }
        chat(who.trim_end_matches(": "), &format!("... {text}"));
        self.keep_line(Role::Alfred, untagged(&(said + text)));
    }
    fn line(&mut self, role: Role, text: &str) {
        if !text.trim().is_empty() {
            chat(&self.who(role), text);
        }
        self.keep_line(role, text);
    }
    fn who(&self, role: Role) -> String {
        match role {
            Role::User => "User".into(),
            _ => self.core.config.assistant_name(),
        }
    }
    fn keep_line(&mut self, role: Role, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        self.transcript(role, text, true);
        let who = self.who(role);
        self.lines.push((format!("{who}: {text}"), self.private));
        let extra = self.lines.len().saturating_sub(200);
        self.lines.drain(..extra);
    }
    fn transcript(&self, role: Role, text: &str, is_final: bool) {
        self.core.bus.publish(Event::Transcript { role, text: text.into(), is_final });
    }

    // ---- tools ----
    fn start_call(&mut self, call: ToolCall, now: f64) {
        self.serial += 1;
        let (serial, tx) = (self.serial, self.tx.clone());
        let done = Box::new(move |reply| {
            let _ = tx.send(Cmd::ToolDone(serial, reply));
        });
        let (epoch, allowed) = (self.ts.epoch, self.ts.tools_allowed());
        let mut entry = Call { serial, call: call.clone(), ticket: None, due: f64::INFINITY, reply: None };
        if self.private && call.name == "save_memory" {
            entry.reply = Some(ToolReply::plain(NOT_SAVED, None));
            return self.calls.push_back(entry);
        }
        if self.telling.is_some() && !READS.contains(&call.name.as_str()) {
            entry.reply = Some(ToolReply::plain(ASK_FIRST, None));
            return self.calls.push_back(entry);
        }
        if let Some(same) = self.background.iter().find(|t| t.running() && t.is(&call)) {
            let text = if same.stopped() {
                format!("Not started: the {} the user stopped has not ended yet. Say so.", call.name)
            } else {
                format!("[ALREADY_DONE] {} is still running for the last request.", call.name)
            };
            entry.reply = Some(ToolReply::plain(text, None));
            return self.calls.push_back(entry);
        }
        self.contexts.private.store(self.private, Ordering::Relaxed);
        match self.dispatcher.start(call, epoch, allowed, done) {
            Started::Refused(reply) => entry.reply = Some(reply),
            Started::Running(ticket) => {
                // A long job is answered at once, so that the turn ends and the mic opens.
                let t = &self.core.tunables;
                let long = ticket.timeout_s > t.tool_timeout_s;
                entry.due = now + if long { t.long_ack_s } else { ticket.timeout_s };
                entry.ticket = Some(ticket);
            }
        }
        self.calls.push_back(entry);
    }

    /// Answers finished calls in the order they came.
    pub async fn answer_calls(&mut self) {
        while self.calls.front().is_some_and(|c| c.reply.is_some()) {
            let Some(Call { call, reply: Some(reply), .. }) = self.calls.pop_front() else { return };
            let msg = ClientMsg::ToolResponse {
                id: call.id,
                name: call.name,
                text: reply.text,
                failed: reply.failed,
                scheduling: reply.scheduling,
            };
            let answered = reply.scheduling != Some("SILENT");
            let sent = self.send(SendKind::ToolResponse, [msg]).await;
            if sent && answered && !self.discard && self.ts.turn == Turn::Quiet {
                // The turn went stale while the tool ran; the model speaks now, so nothing cuts in.
                self.ts.on_model_text(self.now());
            }
            self.ts.on_tool_done(self.now());
            self.discard_at = self.now(); // the reply to it is still to come
            if let Some(result) = reply.result {
                self.effects(&result);
                if let Some(jpeg) = result.image.filter(|_| sent) {
                    let msg = ClientMsg::Image { jpeg, note: result.image_note };
                    self.send(SendKind::Image, [msg]).await; // same turn as its response
                }
            }
            if self.dispatcher.suppressed_streak() >= self.core.tunables.suppressed_before_reset {
                self.dispatcher.reset_streak(); // the model's context is what is stuck
                self.reconnect("tool loop", true);
            }
        }
    }

    fn effects(&mut self, result: &ToolResult) {
        if result.quiet_s > 0.0 {
            self.outbox.hold(self.now() + result.quiet_s);
        }
        if result.then != Then::Nothing {
            self.then = result.then; // after the reply to this was spoken
            self.then_armed = false;
        }
    }
    /// Told as soon as the conversation is idle.
    fn late(&mut self, name: &str, result: ToolResult, private: bool) {
        self.effects(&result);
        if result.silent {
            return; // what it did can be seen or heard
        }
        let mut p = Prompt::tagged(LATE, format!("{name}: {}", result.text)).tools_allowed().private(private);
        if result.image.is_some() {
            p.text = format!("{}\n\n{}", result.text, result.image_note);
            p.image = result.image;
        }
        self.say(p);
    }
    fn unsaid(&self, p: Prompt) {
        let text = match p.image {
            Some(_) => "I looked, but it is too late to answer that. Ask me again.".into(),
            None => p.text,
        };
        self.core.bus.toast(text, Level::Info);
    }

    // ---- what follows from a transition ----
    /// True when it did something, so that everything is looked at again.
    pub fn follow_up(&mut self) -> bool {
        if self.quit {
            return false;
        }
        if !self.ts.model_turn() && self.then_armed {
            self.then_armed = false;
            match std::mem::take(&mut self.then) {
                Then::Sleep => self.sleep("asked"),
                Then::ClearChat => self.clear_chat(),
                // The farewell was the reply just spoken.
                Then::Shutdown => self.begin_shutdown(true, ByeStage::Finish),
                Then::Nothing => {}
            }
            return true;
        }
        if self.go_away_is_due() {
            self.go_away();
            return true;
        }
        self.advance_shutdown()
    }

    /// One app prompt at a time; the next waits for this one's turn to complete.
    pub async fn pump_outbox(&mut self) {
        let now = self.now();
        for p in self.outbox.take_unsaid(now) {
            log::warn!("prompt.dropped tag={}", p.tag);
            self.unsaid(p);
        }
        // `discard`: the server still streams a reply the user stopped, so a prompt would barge in.
        // `calls`: a tool may outlive the stale-turn limit, and the model still waits for it.
        // `crop`: the user is about to ask, and typing does not look like a turn.
        if self.bye.is_some() || self.discard || !self.calls.is_empty() || self.crop.is_some() {
            return;
        }
        // A queued image waits like a prompt; only a tool's own image may follow its response.
        if self.image.is_some() && self.ts.may_send(SendKind::AppPrompt, now) {
            if let Some((jpeg, note)) = self.image.take()
                && self.send(SendKind::Image, [ClientMsg::Image { jpeg, note }]).await
            {
                self.ts.on_prompt_sent(now, true);
            }
        } else if self.ts.may_send(SendKind::AppPrompt, now)
            && let Some(p) = self.outbox.pop_ready(now, self.ts.awake())
        {
            let text = wire_text(&p);
            let msg = match &p.image {
                Some(jpeg) => ClientMsg::Image { jpeg: jpeg.clone(), note: text },
                None => ClientMsg::Text(text),
            };
            if self.send(SendKind::AppPrompt, [msg]).await {
                self.ts.on_prompt_sent(now, p.tools_allowed);
                self.telling = (p.tag == LATE).then_some(now);
                if p.private {
                    self.finish_lines();
                    (self.private, self.private_over) = (true, false);
                }
                if p.tag == "SCHEDULED_JOB" {
                    self.ts.epoch += 1; // the user's own request, made earlier: yesterday's calls do not count
                }
            } else {
                self.outbox.put(p, now); // refused: it stays
            }
        }
    }

    // ---- commands ----
    pub async fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Say(prompt) => self.say(prompt),
            Cmd::UserText { text, shown, about_screen } => self.user_text(&text, &shown, about_screen).await,
            Cmd::Crop(crop) => {
                if crop.is_some() {
                    self.interrupt(); // the user has a question: the mic must not wait for the reply
                    self.wake("screen mode");
                }
                (self.crop, self.shown, self.typing) = (crop, false, false);
                self.hold_mic();
            }
            Cmd::Typing(on) => {
                self.typing = on && self.crop.is_some();
                self.hold_mic();
            }
            Cmd::File(path) => self.file(path),
            Cmd::Image(jpeg, note) => self.image = Some((jpeg, note)), // the newest frame wins
            Cmd::Interrupt => self.stop_all().await,
            Cmd::Sleep(reason) => self.sleep(&reason),
            Cmd::Wake(reason) => self.wake(&reason),
            Cmd::ToggleAwake if self.ts.awake() => {
                self.interrupt(); // the work goes on, and its result is told
                self.sleep("manual");
            }
            Cmd::ToggleAwake => self.wake("manual"),
            Cmd::Mute(muted) => {
                self.ts.set_muted(muted);
                self.core.bus.publish(Event::MicMuted { muted });
            }
            Cmd::Ptt(down) => {
                self.gate.set_ptt_held(down);
                self.talk_held = down;
                self.hold_mic();
                if down {
                    self.talk_key_down().await;
                    self.wake("push to talk");
                }
            }
            Cmd::Reconnect { reason, fresh } => self.reconnect(&reason, fresh),
            Cmd::Retry { key_saved } => self.retry(key_saved),
            Cmd::Config(keys) => self.config_changed(&keys),
            Cmd::ClearChat => self.clear_chat(),
            Cmd::Play(pcm) => self.play(&pcm),
            Cmd::NewChat => self.new_chat(),
            Cmd::Hold(seconds) => self.outbox.hold(self.now() + seconds),
            Cmd::Shutdown { own } => self.say_goodbye(own).await,
            Cmd::QuitSeen => self.from_bus = true,
            Cmd::Drained => self.drained(),
            Cmd::ToolDone(serial, reply) => {
                // Not in the list any more: cancelled.
                if let Some(call) = self.calls.iter_mut().find(|c| c.serial == serial) {
                    call.reply = Some(reply);
                    self.answer_calls().await;
                }
            }
            Cmd::Late { name, result, private } => self.late(&name, result, private),
            Cmd::DuckDone => self.duck_running = false,
            Cmd::SummaryDone => self.summaries = self.summaries.saturating_sub(1),
        }
    }

    /// The talk key and screen mode each hold the microphone open, and neither lets go for the other.
    fn hold_mic(&mut self) {
        let asking = self.crop.is_some();
        self.gate.set_screen(asking, self.typing);
        self.ts.set_held(asking || self.talk_held, self.now());
    }

    fn say(&mut self, p: Prompt) {
        if self.parked {
            self.unpark();
        } else if !matches!(self.phase, Phase::Online | Phase::Connecting(_)) {
            return self.unsaid(p); // shown now, never spoken late
        }
        self.slept_at = self.now(); // asleep, the link stays a while longer for this
        self.outbox.put(p, self.now());
    }

    async fn user_text(&mut self, text: &str, shown: &str, about_screen: bool) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        self.typed_over().await;
        self.finish_lines();
        self.ts.on_user_text(self.now()); // bumps the epoch, wakes
        (self.private, self.private_over) = (about_screen, false);
        self.telling = None;
        self.line(Role::User, shown);
        if let Some(line) = self.lines.last_mut().filter(|_| !shown.trim().is_empty()) {
            line.0 = line.0.replacen("User: ", "User (typed): ", 1); // the memory does not learn from it
        }
        let crop = if about_screen { self.crop.take() } else { None };
        self.typing &= self.crop.is_some();
        self.hold_mic();
        let msg = match crop {
            Some(c) => ClientMsg::Image {
                jpeg: c.jpeg,
                note: format!("{}\n{}\n\n{DREW}\n\n{text}", c.context, c.note),
            },
            None => ClientMsg::Text(text.to_owned()),
        };
        if matches!(self.phase, Phase::Online) {
            if !self.send(SendKind::UserText, [msg.clone()]).await {
                self.stash.push(msg); // the link just died: the next one gets it
            }
        } else if self.parked || matches!(self.phase, Phase::Connecting(_)) {
            self.stash.push(msg);
            self.unpark();
        } else {
            self.core.bus.toast("I am offline right now.", Level::Warn);
        }
    }

    fn file(&mut self, path: String) {
        *self.contexts.attached.lock() = Some(path.clone().into());
        let tx = self.tx.clone();
        // A file on a sleeping disk or a network volume can take a while to answer.
        let job = move || {
            let file = Path::new(&path);
            let part = |p: Option<&std::ffi::OsStr>| p.unwrap_or_default().to_string_lossy().into_owned();
            let (name, ext) = (part(file.file_name()), part(file.extension()).to_lowercase());
            let size = file.metadata().ok().filter(|m| m.is_file()).map_or(0, |m| m.len());
            let text = format!(
                "[FILE_UPLOADED] path={path} | name={name} | type={ext} | size={size} bytes | \
                 Briefly tell the user you have the file and ask what to do with it."
            );
            let _ = tx.send(Cmd::UserText { text, shown: format!("Attached {name}"), about_screen: false });
        };
        self.core.workers.spawn("file", Box::new(job));
    }

    fn drained(&mut self) {
        let Some(speaker) = self.services.audio_out.get() else { return };
        if speaker.idle_since().is_none() {
            return; // new audio arrived since: it will drain again
        }
        let latency = Some(speaker.pending_s().min(1.0)).filter(|s| *s > 0.0);
        self.ts.on_drained(self.now(), latency.unwrap_or(self.core.tunables.out_latency_s));
    }

    fn sleep(&mut self, reason: &str) {
        if self.ts.sleep() {
            self.slept(reason);
        }
    }
    pub fn slept(&mut self, reason: &str) {
        log::info!("asleep ({reason})");
        self.slept_at = self.now();
        self.summarise(true);
    }
    fn wake(&mut self, reason: &str) {
        if self.ts.wake(self.now()) {
            if reason != WAKE_WORD {
                self.gate.reset(); // only the words around the wake word are for him
            }
            log::info!("awake ({reason})");
            self.unpark();
        }
    }
    fn unpark(&mut self) {
        if std::mem::take(&mut self.parked) {
            self.nudge();
        }
    }

    fn retry(&mut self, key_saved: bool) {
        self.key_saved |= key_saved;
        self.policy.retry_now();
        self.parked = false;
        self.nudge_or_renew(key_saved);
    }
    fn nudge_or_renew(&mut self, key_saved: bool) {
        match self.phase {
            Phase::Online | Phase::Connecting(_) if key_saved => self.reconnect("api key", false),
            _ => self.nudge(),
        }
    }

    fn config_changed(&mut self, keys: &[String]) {
        let has = |k: &str| keys.iter().any(|x| x == k);
        let config = self.core.config.clone();
        if has("wake_word_enabled") {
            self.ts.set_wake_enabled(wake_enabled(&config, &self.services));
            self.unpark();
        }
        if has("voice_interrupt") {
            self.barge_off = false; // the user tries it again
            self.watch_setting();
        }
        if has("model_live") {
            self.refused_model = None;
            self.return_tier();
        }
        if has("push_to_talk_enabled") {
            self.gate.set_ptt(config.flag("push_to_talk_enabled"));
        }
        // A device change never reconnects Gemini.
        if let Some(mic) = self.services.audio_in.get().filter(|_| has("input_device") && self.mic_open) {
            mic.reopen();
        }
        if let Some(speaker) = self.services.audio_out.get().filter(|_| has("output_device")) {
            speaker.reopen();
        }
        if RECONNECT_KEYS.into_iter().any(has) {
            // the voice and the model are baked into the handle
            self.reconnect("settings", has("voice_name") || has("model_live"));
        }
    }

    fn clear_chat(&mut self) {
        self.lines.clear();
        self.core.bus.publish(Event::ChatCleared);
        self.reconnect("clear chat", true);
    }

    /// Unlike clear_chat, what was said is still learned from; a talk too short for that goes along.
    fn new_chat(&mut self) {
        self.interrupt();
        self.finish_lines();
        self.summarise(true);
        self.core.bus.publish(Event::ChatCleared);
        self.reconnect("new chat", true);
    }

    // ---- shutdown and memory ----
    async fn say_goodbye(&mut self, own: bool) {
        self.from_bus |= !own;
        if self.bye.is_some() {
            return;
        }
        if self.ts.awake()
            && self.ts.may_send(SendKind::AppPrompt, self.now())
            && let Some(clip) = self.kept_goodbye()
        {
            self.play(&clip);
            return self.begin_shutdown(own, ByeStage::Finish);
        }
        let msg = ClientMsg::Text(wire_text(&Prompt::announce(GOODBYE)));
        let said = self.ts.awake() && self.send(SendKind::AppPrompt, [msg]).await;
        if said {
            self.ts.on_prompt_sent(self.now(), false);
        }
        self.begin_shutdown(own, if said { ByeStage::Start } else { ByeStage::Finish });
    }

    /// A model turn for one word costs as much as any other, so its sound is kept: one file for each voice,
    /// language and form of address.
    fn goodbye_file(&self) -> PathBuf {
        let (config, mut mark) = (&self.core.config, DefaultHasher::new());
        (config.language(), config.user_name()).hash(&mut mark);
        let name = format!("goodbye/{}-{:016x}.pcm", config.voice_name(), mark.finish());
        self.core.paths.home_root().join(name)
    }
    /// None when it could not be heard.
    fn kept_goodbye(&self) -> Option<Vec<i16>> {
        let heard = self.services.audio_out.get().is_some() && !self.core.config.flag("text_only");
        let bytes = std::fs::read(self.goodbye_file()).ok().filter(|b| heard && !b.is_empty())?;
        Some(pcm_from_bytes(&bytes))
    }
    fn drop_goodbye(&mut self) {
        if let Some(bye) = &mut self.bye {
            bye.clip = None;
        }
    }
    fn keep_goodbye(&mut self) {
        let clip = self.bye.as_mut().and_then(|b| b.clip.take()).unwrap_or_default();
        let secs = clip.len() as f64 / 24_000.0;
        // a longer one would be cut off each time
        if clip.is_empty() || secs >= self.core.tunables.goodbye_finish_s {
            return;
        }
        if let Err(e) = atomic_write(&self.goodbye_file(), &pcm_bytes(&clip)) {
            log::warn!("the goodbye was not kept: {e}");
        }
    }

    fn begin_shutdown(&mut self, own: bool, stage: ByeStage) {
        self.from_bus |= !own;
        if self.bye.is_none() {
            self.summarise(false);
            let t = &self.core.tunables;
            let wait = if stage == ByeStage::Start { t.goodbye_start_s } else { t.goodbye_finish_s };
            let clip = (stage == ByeStage::Start).then(Vec::new);
            self.bye = Some(Bye { stage, until: self.now() + wait, clip });
        }
    }

    /// Goodbye begun, goodbye spoken, summary saved: each with a limit.
    fn advance_shutdown(&mut self) -> bool {
        let (now, speaking) = (self.now(), self.ts.model_turn());
        let Some(bye) = &mut self.bye else { return false };
        let late = now >= bye.until;
        let next = match bye.stage {
            ByeStage::Start if speaking || late => ByeStage::Finish,
            ByeStage::Finish if !speaking || late => ByeStage::Summary,
            ByeStage::Summary if self.summaries == 0 || late => {
                self.quit = true;
                return false;
            }
            _ => return false,
        };
        (bye.stage, bye.until) = (next, now + self.core.tunables.goodbye_finish_s);
        true
    }

    /// The conversation goes to disk; the log starts over. `learn`: also read it now, never on quit.
    fn summarise(&mut self, learn: bool) {
        let Some(memory) = self.services.memory.get() else { return };
        let mut lines = std::mem::take(&mut self.lines);
        lines.retain(|l| !l.1); // private ones are never kept
        if lines.len() < 3 {
            self.lines = lines;
            return;
        }
        let lines: Vec<String> = lines.into_iter().map(|l| l.0).collect();
        let tx = self.tx.clone();
        let llm = self.services.llm.get().filter(|_| learn);
        self.summaries += 1;
        let job = move || {
            if let Err(e) = memory.keep_talk(&lines) {
                log::warn!("the conversation was not kept: {e}");
            }
            let _ = tx.send(Cmd::SummaryDone); // quitting waits for this, never for the model
            if let Some(llm) = llm {
                memory.learn(&*llm);
            }
        };
        self.core.workers.spawn("summary", Box::new(job));
    }
    /// What an earlier run kept when it quit.
    pub fn learn_kept(&self) {
        let (Some(memory), Some(llm)) = (self.services.memory.get(), self.services.llm.get()) else { return };
        self.core.workers.spawn("learn", Box::new(move || memory.learn(&*llm)));
    }
}
