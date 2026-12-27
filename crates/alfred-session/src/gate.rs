//! The mic gate: runs on the audio thread, with preroll, hangover and a bounded queue to the
//! session.
use std::collections::VecDeque;
use std::sync::Arc;

use alfred_core::Tunables;
use alfred_core::audio::WakeDetector;
use alfred_core::time::Clock;
use parking_lot::Mutex;
use tokio::sync::Notify;

use crate::state::{GateView, Verdict};

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Audio {
        pcm: Vec<i16>,
        loud: bool,
    },
    /// The user stopped speaking.
    End,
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
}
#[derive(Default)]
struct Mic {
    preroll: VecDeque<Vec<i16>>,
    /// Speech, plus its hangover, lasts until then.
    open_until: Option<f64>,
    queue: VecDeque<Block>,
}
impl Mic {
    /// Drops the oldest audio, never an end marker.
    fn push(&mut self, block: Block, cap: usize) {
        if self.queue.len() >= cap
            && let Some(i) = self.queue.iter().position(|b| *b != Block::End)
        {
            self.queue.remove(i);
        }
        self.queue.push_back(block);
    }
}

pub struct Gate {
    t: Tunables,
    clock: Arc<dyn Clock>,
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
        wake: Option<Arc<dyn WakeDetector>>,
        gate: GateView,
        ptt: bool,
    ) -> Self {
        let view = Mutex::new(View { gate, ptt, ptt_held: false, asking: false, typing: false });
        Self { t, clock, wake, view, mic: Mutex::default(), ready: Notify::new() }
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
    /// Before the mic opens: nothing from before is ever sent.
    pub fn reset(&self) {
        let mut m = self.mic.lock();
        m.open_until = None;
        m.preroll.clear();
    }
    pub fn take(&self) -> VecDeque<Block> {
        std::mem::take(&mut self.mic.lock().queue)
    }

    // ---- audio thread ----
    pub fn on_chunk(&self, pcm: &[i16], level: f32) {
        let now = self.clock.mono();
        let view = *self.view.lock();
        let verdict = view.gate.verdict(now);
        if verdict == Verdict::Wake {
            self.reset(); // nothing from before the sleep is ever sent
            if let Some(wake) = &self.wake {
                wake.feed(pcm);
            }
            return;
        }
        let open = !view.typing && (!view.ptt || view.ptt_held || view.asking);
        let closed = verdict == Verdict::Send && !open;
        let cap = self.t.mic_backlog;
        let mut m = self.mic.lock();
        if verdict == Verdict::Drop || closed {
            m.preroll.clear();
            if m.open_until.take().is_some() && closed {
                m.push(Block::End, cap);
                self.ready.notify_one();
            }
            return;
        }
        let loud = level > self.t.speech_level;
        if loud {
            if m.open_until.is_none() {
                for pcm in std::mem::take(&mut m.preroll) {
                    m.push(Block::Audio { pcm, loud: false }, cap);
                }
            }
            m.open_until = Some(now + self.t.hangover_s);
        }
        let speaking = m.open_until.is_some_and(|until| now < until);
        if speaking {
            m.push(Block::Audio { pcm: pcm.to_vec(), loud }, cap);
        } else {
            if m.open_until.take().is_some() {
                m.push(Block::End, cap);
            }
            if m.preroll.len() >= self.t.preroll_chunks {
                m.preroll.pop_front();
            }
            m.preroll.push_back(pcm.to_vec());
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

    fn gate(ptt: bool) -> (Arc<FakeTime>, Gate) {
        let (time, t) = (FakeTime::new(), Tunables::default());
        let view = TurnState::new(t.clone(), false).gate();
        (time.clone(), Gate::new(t, time, None, view, ptt))
    }
    fn kinds(g: &Gate) -> String {
        let one = |b: Block| match b {
            Block::Audio { loud: true, .. } => 'L',
            Block::Audio { .. } => 'q',
            Block::End => 'E',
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
        assert_eq!(kinds(&g), "L"); // block 5 is from before the sleep
    }
}
