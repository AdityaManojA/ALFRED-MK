//! The mic gate: runs on the audio thread, with a learned noise floor, preroll, hangover and a bounded
//! queue to the session.
use std::collections::VecDeque;
use std::sync::Arc;

use alfred_core::Tunables;
use alfred_core::audio::WakeDetector;
use alfred_core::bus::Meter;
use alfred_core::time::Clock;
use parking_lot::Mutex;
use tokio::sync::Notify;

use crate::barge::Barge;
use crate::state::{GateView, Verdict};

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Audio {
        pcm: Vec<i16>,
        loud: bool,
    },
    /// The user stopped speaking.
    End,
    /// The user talks over Alfred.
    CutIn,
}

/// Room noise: the loudest block of each quarter second, the quietest of those in the last 4 s.
/// Speech has a gap within 4 s, so a long sentence is not taken for the room.
#[derive(Default)]
struct Floor {
    parts: VecDeque<f32>,
    peak: f32,
    blocks: usize,
    /// What a sound without words taught; it halves every 35 s.
    raised: f32,
}
const PART_BLOCKS: usize = 8;
const PARTS: usize = 16;
const FADE: f32 = 0.995;
/// How far above the noise speech starts, and where it ends.
const OPEN_RATIO: f32 = 3.0;
const CLOSE_RATIO: f32 = 2.0;
const OPEN_MARGIN: f32 = 0.03;
/// Blocks looked at for the onset of speech.
const ONSET_WINDOW: usize = 5;
/// Sent from before a cut-in: the window that gave it away and 0.4 s more.
const CUT_IN_BLOCKS: usize = 23;
impl Floor {
    fn add(&mut self, level: f32) {
        self.peak = self.peak.max(level);
        self.blocks += 1;
        if self.blocks == PART_BLOCKS {
            self.parts.push_back(self.peak);
            if self.parts.len() > PARTS {
                self.parts.pop_front();
            }
            (self.peak, self.blocks) = (0.0, 0);
            self.raised *= FADE;
        }
    }
    fn level(&self) -> f32 {
        let low = self.parts.iter().copied().reduce(f32::min).unwrap_or(self.peak);
        low.max(self.raised)
    }
}
/// The int16 RMS behind a level (alfred-audio `loudness`).
fn rms_at(level: f32) -> f32 {
    60.0 + level * 2540.0
}
fn rms(pcm: &[i16]) -> f32 {
    let sum: f64 = pcm.iter().map(|&s| f64::from(s).powi(2)).sum();
    (sum / pcm.len().max(1) as f64).sqrt() as f32
}

#[derive(Clone, Copy)]
struct View {
    gate: GateView,
    ptt: bool,
    ptt_held: bool,
    /// Screen mode waits for a question, which opens the microphone as the talk key does.
    asking: bool,
    /// That question is being typed: nothing that is heard belongs to it.
    typing: bool,
    /// The link is coming up: what is said meanwhile waits.
    connecting: bool,
}
#[derive(Default)]
struct Mic {
    floor: Floor,
    /// Which of the last blocks were loud.
    recent: VecDeque<bool>,
    /// The loudest block of this utterance.
    peak: f32,
    asleep: bool,
    barge: Barge,
    /// The user cut in: the next block that may be sent opens the gate.
    cut: bool,
    preroll: VecDeque<Vec<i16>>,
    /// Speech, plus its hangover, lasts until then.
    open_until: Option<f64>,
    queue: VecDeque<Block>,
}
impl Mic {
    /// Drops the oldest audio, never an end marker.
    fn push(&mut self, block: Block, cap: usize) {
        if self.queue.len() >= cap
            && let Some(i) = self.queue.iter().position(|b| matches!(b, Block::Audio { .. }))
        {
            self.queue.remove(i);
        }
        self.queue.push_back(block);
    }
    /// One in, at most one out: a longer preroll from the sleep stays whole until it is sent.
    fn remember(&mut self, pcm: &[i16], cap: usize) {
        if self.preroll.len() >= cap {
            self.preroll.pop_front();
        }
        self.preroll.push_back(pcm.to_vec());
    }
    fn forget(&mut self) {
        self.open_until = None;
        self.preroll.clear();
        self.recent.clear();
        self.cut = false;
    }
}

pub struct Gate {
    t: Tunables,
    clock: Arc<dyn Clock>,
    meter: Arc<Meter>,
    wake: Option<Arc<dyn WakeDetector>>,
    /// Held for the copy only.
    view: Mutex<View>,
    mic: Mutex<Mic>,
    /// Something is in the queue.
    pub ready: Notify,
}
impl Gate {
    pub fn new(
        t: Tunables,
        clock: Arc<dyn Clock>,
        meter: Arc<Meter>,
        wake: Option<Arc<dyn WakeDetector>>,
        gate: GateView,
        ptt: bool,
    ) -> Self {
        let view = View { gate, ptt, ptt_held: false, asking: false, typing: false, connecting: false };
        let view = Mutex::new(view);
        Self { t, clock, meter, wake, view, mic: Mutex::default(), ready: Notify::new() }
    }

    // ---- session side ----
    pub fn set(&self, gate: GateView) {
        self.view.lock().gate = gate;
    }
    pub fn set_ptt(&self, on: bool) {
        self.view.lock().ptt = on;
    }
    pub fn set_ptt_held(&self, down: bool) {
        self.view.lock().ptt_held = down;
    }
    pub fn set_screen(&self, asking: bool, typing: bool) {
        let mut view = self.view.lock();
        (view.asking, view.typing) = (asking, typing);
    }
    pub fn set_connecting(&self, on: bool) {
        self.view.lock().connecting = on;
    }
    /// Before the mic opens: nothing from before is ever sent. What the room is like stays known.
    pub fn reset(&self) {
        self.mic.lock().forget();
    }
    /// The loudest block of this utterance is as loud as only speech is.
    pub fn is_clear(&self) -> bool {
        self.mic.lock().peak >= self.t.open_level_max
    }
    /// The sound that opened the gate had no words in it: shuts it, and learns that sound as the
    /// room's. False when it had shut already.
    pub fn no_words(&self) -> bool {
        let m = &mut *self.mic.lock();
        m.floor.raised = m.floor.raised.max(m.peak * 1.25 / OPEN_RATIO);
        let open = m.open_until.is_some();
        m.forget();
        m.queue.clear();
        open
    }
    /// Levels for the log: the room, what counts as speech, the loudest block of this utterance.
    pub fn heard(&self) -> String {
        let m = self.mic.lock();
        let floor = m.floor.level();
        format!("floor={floor:.3} open={:.3} peak={:.3}", self.levels(floor).0, m.peak)
    }
    /// Where speech starts and where it ends, over this floor.
    fn levels(&self, floor: f32) -> (f32, f32) {
        let (least, most) = (self.t.speech_level, self.t.open_level_max);
        let open = least.max(floor * OPEN_RATIO).max(floor + OPEN_MARGIN).min(most);
        (open, least.max(floor * CLOSE_RATIO).min(open))
    }
    pub fn take(&self) -> VecDeque<Block> {
        std::mem::take(&mut self.mic.lock().queue)
    }

    // ---- audio thread ----
    pub fn on_chunk(&self, pcm: &[i16], level: f32) {
        let now = self.clock.mono();
        let view = *self.view.lock();
        let verdict = view.gate.verdict(now);
        let mut m = self.mic.lock();
        if matches!(verdict, Verdict::Send | Verdict::Wake) {
            m.floor.add(level); // while he speaks it would learn his echo
        }
        let floor = m.floor.level();
        if verdict == Verdict::Wake {
            if !std::mem::replace(&mut m.asleep, true) {
                m.forget(); // nothing from before the sleep is ever sent
            }
            m.remember(pcm, self.t.wake_preroll_blocks);
            drop(m);
            if let Some(wake) = &self.wake {
                wake.feed(pcm);
            }
            return;
        }
        m.asleep = false;
        let open = !view.typing && (!view.ptt || view.ptt_held || view.asking);
        let closed = verdict == Verdict::Send && !open;
        let mut cap = if view.connecting { self.t.mic_backlog_connecting } else { self.t.mic_backlog };
        if verdict == Verdict::Watch {
            if !open {
                return m.forget(); // the talk key is up: this is not for him
            }
            m.open_until = None;
            m.remember(pcm, self.t.wake_preroll_blocks);
            if view.gate.model_turn && !m.cut && m.barge.next(rms(pcm), self.meter.out_rms(), rms_at(floor)) {
                m.cut = true;
                let old = m.preroll.len().saturating_sub(CUT_IN_BLOCKS);
                m.preroll.drain(..old);
                m.push(Block::CutIn, cap);
                self.ready.notify_one();
            }
            return;
        }
        m.barge = Barge::default(); // the next reply teaches its echo again
        if verdict == Verdict::Drop || closed {
            let was_open = m.open_until.is_some();
            m.forget();
            if was_open && closed {
                m.push(Block::End, cap);
                self.ready.notify_one();
            }
            return;
        }
        // The talk key says that this is speech.
        let plain = self.t.speech_level;
        let ((open_at, close_at), onset) =
            if view.ptt_held { ((plain, plain), 1) } else { (self.levels(floor), self.t.onset_blocks) };
        if m.recent.len() == ONSET_WINDOW {
            m.recent.pop_front();
        }
        m.recent.push_back(level > open_at);
        let loud = if m.open_until.is_some_and(|until| now < until) {
            level > close_at
        } else {
            let hits = m.recent.iter().filter(|hit| **hit).count();
            std::mem::take(&mut m.cut) || (level > open_at && hits >= onset)
        };
        if loud {
            if m.open_until.is_none() {
                m.peak = 0.0;
                cap += m.preroll.len(); // a long preroll goes out whole
                for pcm in std::mem::take(&mut m.preroll) {
                    m.push(Block::Audio { pcm, loud: false }, cap);
                }
            }
            m.open_until = Some(now + self.t.hangover_s);
            m.peak = m.peak.max(level);
        }
        let speaking = m.open_until.is_some_and(|until| now < until);
        if speaking {
            m.push(Block::Audio { pcm: pcm.to_vec(), loud }, cap);
        } else {
            if m.open_until.take().is_some() {
                m.push(Block::End, cap);
            }
            m.remember(pcm, self.t.preroll_chunks);
        }
        if !m.queue.is_empty() {
            self.ready.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::TurnState;
    use alfred_core::testkit::FakeTime;

    /// One loud block is speech.
    fn gate(ptt: bool) -> (Arc<FakeTime>, Gate) {
        with(ptt, Tunables { onset_blocks: 1, ..Default::default() })
    }
    fn with(ptt: bool, t: Tunables) -> (Arc<FakeTime>, Gate) {
        let time = FakeTime::new();
        let view = TurnState::new(t.clone(), false).gate();
        (time.clone(), Gate::new(t, time, Arc::default(), None, view, ptt))
    }
    /// Blocks of 32 ms with these levels, in real time; what went out.
    fn hear(time: &FakeTime, g: &Gate, levels: impl IntoIterator<Item = f32>) -> String {
        let one = |level| {
            time.advance(0.032);
            g.on_chunk(&[0], level);
            kinds(g)
        };
        levels.into_iter().map(one).collect()
    }
    /// A room whose blocks lie between 0.034 and 0.074, as measured on the user's Mac.
    fn room(i: usize) -> f32 {
        0.034 + 0.04 * ((i * 7919) % 101) as f32 / 100.0
    }
    /// Words of 0.4 s with gaps of 0.3 s.
    fn talk(i: usize) -> f32 {
        if i % 22 < 13 { 0.4 + 0.3 * (i % 5) as f32 / 5.0 } else { room(i) }
    }
    fn kinds(g: &Gate) -> String {
        let one = |b: Block| match b {
            Block::Audio { loud: true, .. } => 'L',
            Block::Audio { .. } => 'q',
            Block::End => 'E',
            Block::CutIn => 'C',
        };
        g.take().into_iter().map(one).collect()
    }

    #[test]
    fn preroll_hangover_and_one_end() {
        let (time, g) = gate(false);
        for i in 0..20 {
            g.on_chunk(&[i], 0.0);
        }
        assert_eq!(kinds(&g), "");
        g.on_chunk(&[99], 0.5);
        let sent = g.take();
        assert_eq!(sent.len(), 17); // the newest 16 quiet blocks, then the loud one
        assert_eq!(sent[0], Block::Audio { pcm: vec![4], loud: false });
        time.advance(1.0);
        g.on_chunk(&[0], 0.0);
        assert_eq!(kinds(&g), "q");
        time.advance(0.3);
        g.on_chunk(&[0], 0.0);
        g.on_chunk(&[0], 0.0);
        assert_eq!(kinds(&g), "E");
    }

    #[test]
    fn the_backlog_is_bounded_and_keeps_the_end_marker() {
        let (time, g) = gate(false);
        g.on_chunk(&[0], 0.5);
        time.advance(2.0);
        g.on_chunk(&[0], 0.0);
        for _ in 0..60 {
            g.on_chunk(&[0], 0.5);
        }
        let queue = g.take();
        assert_eq!((queue.len(), &queue[0]), (40, &Block::End));
    }

    #[test]
    fn push_to_talk_sends_only_while_held() {
        let (_time, g) = gate(true);
        g.on_chunk(&[0], 0.5);
        assert_eq!(kinds(&g), "");
        g.set_ptt_held(true);
        g.on_chunk(&[0], 0.5);
        g.set_ptt_held(false);
        g.on_chunk(&[0], 0.5);
        g.on_chunk(&[0], 0.5);
        assert_eq!(kinds(&g), "LE");
        g.set_ptt(false);
        g.on_chunk(&[0], 0.5);
        assert_eq!(kinds(&g), "L");
    }

    #[test]
    fn a_shut_gate_forgets_the_preroll() {
        let (_time, g) = gate(false);
        let open = g.view.lock().gate;
        g.on_chunk(&[1], 0.0);
        g.set(GateView { model_turn: true, ..open });
        g.on_chunk(&[2], 0.9);
        g.set(open);
        g.on_chunk(&[3], 0.0);
        g.reset(); // the mic was closed and opened again
        g.on_chunk(&[4], 0.9);
        assert_eq!(kinds(&g), "L");
        g.reset();
        g.on_chunk(&[5], 0.0);
        g.set(GateView { awake: false, wake_enabled: true, ..open });
        g.on_chunk(&[6], 0.0);
        g.set(open);
        g.on_chunk(&[7], 0.9);
        assert_eq!(kinds(&g), "qL"); // block 5 is from before the sleep, 6 may be the wake word
    }

    #[test]
    fn a_quiet_room_with_noise_never_opens() {
        let (time, g) = with(false, Tunables::default());
        assert_eq!(hear(&time, &g, (0..2000).map(room)), "");
    }

    #[test]
    fn speech_over_that_noise_is_one_utterance_with_one_end() {
        let (time, g) = with(false, Tunables::default());
        hear(&time, &g, (0..200).map(room));
        let said = hear(&time, &g, (0..40).map(talk).chain((0..60).map(room)));
        assert!(said.starts_with("qqqqqqqqqqqqqqqqL") && said.ends_with('E'), "{said}");
        assert_eq!(said.matches('E').count(), 1);
    }

    #[test]
    fn a_long_sentence_is_never_taken_for_the_room() {
        let (time, g) = with(false, Tunables::default());
        hear(&time, &g, (0..200).map(room));
        let said = hear(&time, &g, (0..1000).map(talk)); // 32 s
        assert!(!said.contains('E') && said.len() > 1000);
        assert!(g.mic.lock().floor.level() < 0.08);
    }

    #[test]
    fn a_fan_that_starts_is_learned() {
        let (time, g) = with(false, Tunables::default());
        hear(&time, &g, (0..200).map(room));
        let fan = |i: usize| 0.2 + 0.02 * (i % 3) as f32;
        let said = hear(&time, &g, (0..400).map(fan));
        assert!(said.starts_with('q') && said.ends_with('E'), "it opens once, then shuts: {said}");
        assert_eq!(hear(&time, &g, (0..400).map(fan)), "");
        assert!(hear(&time, &g, (0..40).map(talk)).contains('L'), "speech still gets through");
    }

    #[test]
    fn a_click_is_not_speech() {
        let (time, g) = with(false, Tunables::default());
        let click = |i: usize| if i % 50 < 2 { 0.9 } else { room(i) };
        assert_eq!(hear(&time, &g, (10..500).map(click)), "");
    }

    #[test]
    fn a_sound_without_words_shuts_the_gate_and_does_not_open_it_again() {
        let (time, g) = with(false, Tunables::default());
        hear(&time, &g, (0..200).map(room));
        let hum = |i: usize| if i % 40 < 20 { 0.24 } else { room(i) }; // with gaps: the floor misses it
        assert!(hear(&time, &g, (0..100).map(hum)).contains('L'));
        assert!(!g.is_clear() && g.no_words());
        assert_eq!(hear(&time, &g, (0..100).map(hum)), "");
        assert!(!g.no_words());
        assert!(hear(&time, &g, (0..40).map(talk)).contains('L') && g.is_clear());
    }

    #[test]
    fn the_talk_key_needs_no_loudness_above_the_room() {
        let (time, g) = with(true, Tunables::default());
        hear(&time, &g, (0..200).map(room));
        g.set_ptt_held(true);
        assert!(hear(&time, &g, [0.06]).ends_with('L')); // a whisper
    }

    #[test]
    fn with_the_talk_key_up_nobody_cuts_in() {
        for held in [false, true] {
            let (time, g) = with(true, Tunables::default());
            let open = g.view.lock().gate;
            g.meter.set_out_rms(3000.0);
            g.set_ptt_held(held);
            g.set(GateView { model_turn: true, watch: true, ..open });
            for amp in [200; 100].into_iter().chain([3000; 10]) {
                time.advance(0.032);
                g.on_chunk(&[amp; 4], 0.5);
            }
            assert_eq!(kinds(&g), if held { "C" } else { "" });
        }
    }

    #[test]
    fn a_cut_in_keeps_the_words_that_gave_it_away() {
        let (time, g) = with(false, Tunables::default());
        let open = g.view.lock().gate;
        g.meter.set_out_rms(3000.0);
        g.set(GateView { model_turn: true, watch: true, ..open });
        let say = |amp: i16, n: usize| {
            for _ in 0..n {
                time.advance(0.032);
                g.on_chunk(&[amp; 4], 0.5);
            }
        };
        say(200, 100); // his echo
        assert_eq!(kinds(&g), "");
        say(3000, 10);
        assert_eq!(kinds(&g), "C");
        g.set(GateView { watch: true, echo_until: time.mono() + 0.05, cut: true, ..open });
        say(3000, 1); // the device still plays: kept, not sent
        assert_eq!(kinds(&g), "");
        g.set(open);
        time.advance(0.1);
        say(3000, 1);
        let sent = g.take();
        let words = |b: &&Block| matches!(b, Block::Audio { pcm, .. } if pcm[0] == 3000);
        assert_eq!(sent.iter().filter(words).count(), 12);
    }
}
