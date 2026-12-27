//! The wake thread: scores 80 ms frames while Alfred sleeps.
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use alfred_core::audio::WakeDetector;
use alfred_core::bus::{Event, WakeState};
use alfred_core::{AlfredError, Core, Res};
use parking_lot::{Condvar, Mutex};

use crate::enrol::Enrolment;
use crate::features::{FRAME, WakeModel};
use crate::voiceprint::{Voiceprint, rms};

/// Blocks; the oldest is dropped beyond this.
const QUEUE: usize = 60;
/// Frames (about 1.5 s) kept for the level floor and the voice check.
const WINDOW: usize = 19;
/// Silent frames that clear the model's rolling window.
const FLUSH: usize = 20;
/// A near miss is logged this often at most.
const NEAR_S: f64 = 5.0;

/// One frame -> score.
type Score = Box<dyn FnMut(&[i16]) -> Res<f32> + Send>;
type Load = Box<dyn Fn() -> Res<Score> + Send + Sync>;
type OnWake = Arc<dyn Fn(f32) + Send + Sync>;

/// One start..stop: the queue between the audio thread and the wake thread.
#[derive(Default)]
struct Run {
    queue: Mutex<Queue>,
    changed: Condvar,
}
#[derive(Default)]
struct Queue {
    blocks: VecDeque<Vec<i16>>,
    stopped: bool,
}
impl Run {
    fn push(&self, block: Vec<i16>) {
        let mut q = self.queue.lock();
        if q.blocks.len() >= QUEUE {
            q.blocks.pop_front();
        }
        q.blocks.push_back(block);
        self.changed.notify_one();
    }
    /// None once stopped.
    fn next(&self) -> Option<Vec<i16>> {
        let mut q = self.queue.lock();
        while !q.stopped {
            if let Some(block) = q.blocks.pop_front() {
                return Some(block);
            }
            self.changed.wait(&mut q);
        }
        None
    }
    fn stop(&self) {
        self.queue.lock().stopped = true;
        self.changed.notify_one();
    }
    fn stopped(&self) -> bool {
        self.queue.lock().stopped
    }
}

struct State {
    status: WakeState,
    run: Option<Arc<Run>>,
    on_wake: Option<OnWake>,
}

struct Inner {
    core: Arc<Core>,
    voice: Arc<Voiceprint>,
    enrolment: Arc<Enrolment>,
    load: Load,
    /// The loaded model between two sleeps: loading it again left him deaf for a moment.
    kept: Mutex<Option<Score>>,
    state: Mutex<State>,
    quiet_until: Mutex<f64>,
}

pub struct WakeWord(Arc<Inner>);

impl WakeWord {
    pub fn new(core: Arc<Core>, voice: Arc<Voiceprint>, enrolment: Arc<Enrolment>) -> Self {
        let paths = core.paths.clone();
        let (enough, enough_head) = (core.tunables.wake_threshold, core.tunables.wake_head_threshold);
        let head = enrolment.head.clone();
        let load = move || {
            let (mut model, head) = (WakeModel::load(&paths)?, head.clone());
            Ok(Box::new(move |frame: &[i16]| {
                let score = model.predict(frame)?;
                // on the model's scale, where both have the same threshold
                let own =
                    head.lock().as_ref().zip(model.feats()).map(|(h, f)| h.score(f) / enough_head * enough);
                Ok(score.max(own.unwrap_or(0.0)))
            }) as Score)
        };
        Self::with(core, voice, enrolment, Box::new(load))
    }
    fn with(core: Arc<Core>, voice: Arc<Voiceprint>, enrolment: Arc<Enrolment>, load: Load) -> Self {
        let state = Mutex::new(State { status: WakeState::Off, run: None, on_wake: None });
        Self(Arc::new(Inner {
            core,
            voice,
            enrolment,
            load,
            kept: Mutex::new(None),
            state,
            quiet_until: Mutex::new(0.0),
        }))
    }
}

impl WakeDetector for WakeWord {
    fn start(&self, on_wake: OnWake) {
        let run = Arc::new(Run::default());
        let changed = {
            let mut s = self.0.state.lock();
            s.on_wake = Some(on_wake);
            if s.run.is_some() {
                return;
            }
            s.run = Some(run.clone());
            // "unavailable" stays until a load succeeds
            s.status != WakeState::Unavailable && s.set(WakeState::Loading)
        };
        if changed {
            self.0.announce();
        }
        let (inner, own) = (self.0.clone(), run.clone());
        let thread = std::thread::Builder::new().name("wake".into());
        if let Err(e) = thread.spawn(move || inner.work(&own)) {
            self.0.unavailable(&run, &e.to_string());
        }
    }

    /// Returns at once; the thread leaves after the frame in hand.
    fn stop(&self) {
        let changed = {
            let mut s = self.0.state.lock();
            let Some(run) = s.run.take() else { return };
            run.stop();
            s.status != WakeState::Unavailable && s.set(WakeState::Off)
        };
        if changed {
            self.0.announce();
        }
    }

    fn feed(&self, pcm: &[i16]) {
        let run = self.0.state.lock().run.clone();
        if let Some(run) = run {
            run.push(pcm.to_vec());
        }
    }

    fn status(&self) -> WakeState {
        self.0.state.lock().status
    }
}

impl State {
    fn set(&mut self, status: WakeState) -> bool {
        std::mem::replace(&mut self.status, status) != status
    }
    fn owns(&self, run: &Arc<Run>) -> bool {
        self.run.as_ref().is_some_and(|r| Arc::ptr_eq(r, run))
    }
}

impl Inner {
    /// Publishes without the lock; when another thread changed the status meanwhile, once more, so
    /// the last event is always the truth.
    fn announce(&self) {
        loop {
            let status = self.state.lock().status;
            self.core.bus.publish(Event::WakeStatus { status });
            if self.state.lock().status == status {
                return;
            }
        }
    }

    fn unavailable(&self, run: &Arc<Run>, why: &str) {
        log::warn!("wake word unavailable: {why}");
        let changed = {
            let mut s = self.state.lock();
            let mine = s.owns(run);
            if mine {
                s.run = None;
            }
            mine && s.set(WakeState::Unavailable)
        };
        if changed {
            self.announce();
        }
    }

    fn work(&self, run: &Arc<Run>) {
        // a dead thread that still counts as Ready could never be started again
        let done = catch_unwind(AssertUnwindSafe(|| self.listen(run)))
            .unwrap_or_else(|_| Err(AlfredError::internal("the wake thread panicked")));
        // after a quick restart the speaker model belongs to the newer run
        let newer = self.state.lock().run.as_ref().is_some_and(|r| !Arc::ptr_eq(r, run));
        if !newer {
            self.voice.hold(false);
        }
        if let Err(e) = done {
            self.unavailable(run, &e.say);
        }
    }

    fn listen(&self, run: &Arc<Run>) -> Res<()> {
        let kept = self.kept.lock().take();
        let mut score = kept.map_or_else(|| (self.load)(), Ok)?;
        // a model that failed is not kept
        self.hear(run, &mut score)?;
        *self.kept.lock() = Some(score);
        Ok(())
    }
    fn hear(&self, run: &Arc<Run>, score: &mut Score) -> Res<()> {
        let flush = |score: &mut Score| (0..FLUSH).try_for_each(|_| score(&[0; FRAME]).map(|_| ()));
        if run.stopped() {
            return Ok(());
        }
        flush(score)?;
        if self.voice.has_profile() {
            self.voice.hold(true);
        }
        let changed = {
            let mut s = self.state.lock();
            s.owns(run) && s.set(WakeState::Ready)
        };
        if changed {
            self.announce();
        }
        let t = &self.core.tunables;
        let mut buf: Vec<i16> = vec![];
        let mut heard: VecDeque<(f64, Vec<i16>)> = VecDeque::new();
        let (mut hits, mut near_at) = (0, f64::NEG_INFINITY);
        while let Some(block) = run.next() {
            buf.extend(block);
            while buf.len() >= FRAME && !run.stopped() {
                let frame: Vec<i16> = buf.drain(..FRAME).collect();
                let value = score(&frame)?;
                if heard.len() == WINDOW {
                    heard.pop_front();
                }
                heard.push_back((rms(&frame), frame));
                // the score peaks after the word, when the current frame may already be silent, so
                // the level floor looks at the whole window
                let loud = heard.iter().any(|(level, _)| *level >= f64::from(t.wake_rms_min));
                hits = if value >= t.wake_threshold && loud { hits + 1 } else { 0 };
                if hits < t.wake_frames {
                    let now = self.core.clock.mono();
                    if loud && value >= t.wake_threshold / 2.0 && now - near_at >= NEAR_S {
                        near_at = now;
                        log::info!("wake.near score={value:.3} needs={:.3}", t.wake_threshold);
                    }
                    continue;
                }
                hits = 0;
                let now = self.core.clock.mono();
                {
                    let mut until = self.quiet_until.lock();
                    if now < *until {
                        continue;
                    }
                    *until = now + t.wake_cooldown_s;
                }
                let pcm = voiced(heard.drain(..).collect());
                self.candidate(value, &pcm, run);
                if run.stopped() {
                    return Ok(());
                }
                flush(score)?;
                buf.clear();
            }
        }
        Ok(())
    }

    fn candidate(&self, score: f32, pcm: &[i16], run: &Run) {
        if self.enrolment.active() {
            return;
        }
        if self.voice.has_profile() {
            let (matched, voice) = self.voice.verify(pcm);
            if !matched {
                log::info!("wake_rejected score={score:.3} voice={voice:.3}");
                return;
            }
        }
        {
            let mut q = run.queue.lock();
            if q.stopped {
                return; // woken by hand while the voice was being checked
            }
            q.blocks.clear(); // the tail of the same utterance
        }
        log::info!("wake score={score:.3}");
        let on_wake = self.state.lock().on_wake.clone();
        if let Some(f) = on_wake
            && catch_unwind(AssertUnwindSafe(|| f(score))).is_err()
        {
            log::error!("wake handler failed");
        }
    }
}

/// From the first to the last frame with a voice: the quiet around it is nobody's voice One frame
/// more on each side keeps soft beginnings, and a short phrase long enough to check.
fn voiced(frames: Vec<(f64, Vec<i16>)>) -> Vec<i16> {
    let floor = frames.iter().map(|(level, _)| *level).fold(0.0, f64::max) / 10.0;
    let first = frames.iter().position(|(level, _)| *level >= floor).unwrap_or(0).saturating_sub(1);
    let last = frames.iter().rposition(|(level, _)| *level >= floor).map_or(0, |i| i + 2);
    frames.into_iter().take(last).skip(first).flat_map(|(_, f)| f).collect()
}

#[cfg(test)]
mod tests;
