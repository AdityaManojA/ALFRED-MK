//! What cuts in on what: stop, the talk key, talking over him, a reply that starts over the user,
//! a sound without words.
use alfred_core::bus::Level;
use alfred_core::link::{ClientMsg, ServerEvent};

use crate::dispatch::Ticket;
use crate::session::Task;
use crate::state::{SendKind, Turn};

/// A stopped tool that still runs after this cannot be stopped, and the user hears of it.
const STOP_GRACE_S: f64 = 2.0;

/// The whole utterance is an order to stop, his name and politeness aside.
fn is_stop(heard: &str, name: &str) -> bool {
    let words = |s: &str| -> Vec<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(Into::into)
            .collect()
    };
    let name = words(name);
    let mut said = words(heard);
    said.retain(|w| !name.contains(w) && !matches!(w.as_str(), "hey" | "please" | "ok" | "okay"));
    let said = said.join(" ");
    matches!(
        said.as_str(),
        "stop"
            | "stop it"
            | "stop that"
            | "stop stop"
            | "cancel"
            | "cancel it"
            | "cancel that"
            | "never mind"
            | "nevermind"
    )
}

impl Task {
    /// His speech only: the work goes on.
    pub fn interrupt(&mut self) {
        self.cut_speech();
        self.ts.on_interrupted(self.now());
    }
    fn cut_speech(&mut self) {
        self.discard = self.server_turn; // drop the rest of a reply still streaming
        self.discard_at = self.now();
        self.private_over |= self.ts.model_turn();
        self.held.clear();
        if let Some(speaker) = self.services.audio_out.get() {
            speaker.flush();
        }
    }
    /// The user starts to talk over him: what the microphone hears from now on is kept.
    async fn cut_in(&mut self) {
        self.cut_speech();
        self.ts.on_barge_in(self.now());
        self.sync();
        self.release_tools(true).await;
    }
    /// Speech and work.
    pub async fn stop_all(&mut self) {
        self.interrupt();
        self.background.iter().for_each(|t| drop(t.stop()));
        let mut stopped = false;
        for call in self.calls.iter_mut().filter(|c| c.reply.is_none()) {
            call.reply = call.ticket.as_ref().and_then(Ticket::stop);
            call.due = f64::INFINITY;
            self.background.extend(call.ticket.take());
            stopped = true;
        }
        self.background.retain(Ticket::running);
        self.stop_check = (!self.background.is_empty()).then(|| self.now() + STOP_GRACE_S);
        self.answer_quietly(stopped).await;
    }
    /// Not every tool looks whether it was stopped.
    pub fn check_stopped(&mut self) {
        self.stop_check = None;
        let still = self.background.iter().filter(|t| t.running() && t.stopped());
        let mut names: Vec<String> = still.map(|t| t.name().replace('_', " ")).collect();
        names.dedup();
        if !names.is_empty() {
            let names = names.join(" and ");
            let text = format!("I stopped waiting for {names}, but could not halt it: it may still finish.");
            self.core.bus.toast(text, Level::Warn);
        }
    }
    /// The model gets its answers now, and the tools work on.
    async fn release_tools(&mut self, quiet: bool) {
        let mut released = false;
        for call in self.calls.iter_mut().filter(|c| c.reply.is_none()) {
            call.reply = call.ticket.as_ref().and_then(Ticket::give_up);
            call.due = f64::INFINITY;
            self.background.extend(call.ticket.take());
            released = true;
        }
        self.background.retain(Ticket::running);
        if quiet {
            self.answer_quietly(released).await;
        } else if released {
            self.discard = false; // the model waits at its calls: nothing of the old reply still streams
            self.answer_calls().await;
        }
    }
    /// What the model says to these answers is not wanted, unless the user spoke in between.
    async fn answer_quietly(&mut self, any: bool) {
        if any {
            (self.server_turn, self.discard) = (true, true);
            self.muted_at = self.now();
            self.answer_calls().await;
        }
    }

    // ---- the talk key and typed text ----
    pub async fn talk_key_down(&mut self) {
        if self.ts.model_turn() || !self.calls.is_empty() {
            self.cut_in().await;
        } else {
            self.ts.on_barge_in(self.now()); // his echo may still be in the room
        }
    }
    pub async fn typed_over(&mut self) {
        self.interrupt(); // the rest of the reply is not wanted
        self.release_tools(false).await;
    }

    // ---- spoken stop ----
    /// Judged when the model begins to answer, not on every fragment: "stop" also starts
    /// "stop the music". Without work in the background "stop" is the model's to understand.
    pub async fn heard_stop(&mut self, event: &ServerEvent) {
        let answer =
            matches!(event, ServerEvent::Audio(_) | ServerEvent::OutputText(_) | ServerEvent::ToolCalls(_));
        if answer
            && !self.discard
            && self.background.iter().any(|t| t.running() && !t.stopped())
            && is_stop(&self.heard, &self.core.config.assistant_name())
        {
            log::info!("stopped by voice");
            self.model_output();
            self.ts.on_model_text(self.now());
            self.stop_all().await;
        }
    }

    // ---- talking over him ----
    pub async fn on_cut_in(&mut self) {
        if !self.ts.model_turn() {
            return;
        }
        log::info!("the user talks over him {}", self.gate.heard());
        self.barge_until = Some(self.now() + self.core.tunables.barge_words_s);
        self.cut_in().await;
    }
    /// No words came after it: that was his own echo, so this is no place to listen while he speaks.
    pub fn false_cut_in(&mut self) {
        self.barge_until = None;
        self.barge_off = true;
        self.ts.set_watch(false);
        log::warn!("voice interruption is off: a cut-in had no words {}", self.gate.heard());
        self.core.bus.toast(
            "I mistook my own voice for yours, so talking over me is off for now. Headphones help. \
             To try again, switch it off and on in Settings.",
            Level::Warn,
        );
    }
    pub fn watch_setting(&mut self) {
        let on = self.core.config.flag("voice_interrupt") && !self.barge_off;
        self.ts.set_watch(on);
    }

    // ---- a reply that starts over the user ----
    /// Takes the event when it has to wait until it is clear whether the user goes on.
    pub fn hold_reply(&mut self, event: &ServerEvent) -> bool {
        let now = self.now();
        let spoken = matches!(event, ServerEvent::Audio(_));
        let part = spoken
            || matches!(
                event,
                ServerEvent::OutputText(_) | ServerEvent::TurnDone | ServerEvent::GenerationDone
            );
        if self.held.is_empty() {
            let over =
                self.ts.turn == Turn::User && now - self.ts.last_speech() < self.core.tunables.overlap_s;
            if !(spoken && over && !self.discard) {
                return false;
            }
            self.held_from = now;
            self.held_words = false;
        }
        if part {
            self.held.push(event.clone());
        }
        part
    }
    pub fn held_ends(&self) -> Option<f64> {
        let t = &self.core.tunables;
        let quiet = self.ts.last_speech() + t.overlap_s;
        (!self.held.is_empty()).then(|| quiet.min(self.held_from + t.reply_held_s))
    }
    /// The user is quiet: it is played. He went on with words: it is dropped, and the server hears
    /// the rest. Sound without words may be noise the server does not hear as him: it waits on until
    /// he is quiet, the server interrupts, or the whole reply is here and nothing interrupted it.
    pub async fn end_hold(&mut self, now: f64) {
        let loud = now - self.ts.last_speech() < self.core.tunables.overlap_s;
        if loud && !self.held_words && !self.held.contains(&ServerEvent::TurnDone) {
            self.held_from = f64::INFINITY;
            return;
        }
        let held = std::mem::take(&mut self.held);
        if loud && self.held_words {
            log::info!("a reply over the user was dropped");
            let over = held.contains(&ServerEvent::TurnDone);
            (self.server_turn, self.discard, self.discard_at) = (!over, !over, now);
            return;
        }
        for event in held {
            Box::pin(self.handle(event)).await;
        }
    }

    /// It has waited its time, and now it is clear what the sound was.
    pub async fn judge_hold(&mut self) {
        let clear = self.held_words || self.held.contains(&ServerEvent::TurnDone);
        if !self.held.is_empty() && self.held_from == f64::INFINITY && clear {
            self.end_hold(self.now()).await;
        }
    }

    // ---- sounds ----
    /// The user's turn was a noise, or its words are long over: the server must not wait for its end.
    pub async fn no_words(&mut self) {
        log::info!("a sound without words {}", self.gate.heard());
        if self.gate.no_words() {
            self.send(SendKind::MicAudio, [ClientMsg::AudioEnd]).await;
        }
    }
    /// A voice sample: like a reply of its own, so the microphone is shut while it plays.
    pub fn play(&mut self, pcm: &[i16]) {
        let now = self.now();
        let Some(speaker) = self.services.audio_out.get() else { return };
        if self.ts.turn != Turn::Quiet || self.server_turn {
            return self.core.bus.toast("Try the sample again when I am done.", Level::Info);
        }
        self.ts.on_model_audio(now);
        self.sync();
        speaker.play(pcm);
        self.ts.on_turn_done(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bare_stop_is_a_stop() {
        for yes in ["Stop.", "Alfred, stop!", "please stop that", " cancel that ", "Never mind."] {
            assert!(is_stop(yes, "Alfred"), "{yes}");
        }
        for no in ["stop the music", "", "Alfred", "don't stop", "cancel my meeting", "stop at five"] {
            assert!(!is_stop(no, "Alfred"), "{no}");
        }
    }
}
