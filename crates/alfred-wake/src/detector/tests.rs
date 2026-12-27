//! Detection rules, queue, lifecycle and voice gate with a fake model; no audio device.
use super::*;
use crate::voiceprint::Campplus;
use crate::voiceprint::fakes::write_profile;
use alfred_core::bus::EventKind;
use alfred_core::testkit::TestBed;
use alfred_core::{AlfredError, user};
use serde_json::json;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

const HIT: f32 = 0.5;
const MISS: f32 = 0.01;
const SOON: Duration = Duration::from_secs(5);

/// The fake model reads its score from the first sample.
fn frame(score: f32, loud: bool) -> Vec<i16> {
    let mut f = vec![if loud { 1000 } else { 0 }; FRAME];
    f[0] = (score * 1000.0).round() as i16;
    f
}

#[derive(Default)]
struct Seen {
    frames: usize,
    flushed: usize,
}
#[derive(Clone, Default)]
struct Model(Arc<(Mutex<Seen>, Condvar)>);
impl Model {
    fn wait(&self, done: impl Fn(&Seen) -> bool) {
        let mut seen = self.0.0.lock();
        let until = Instant::now() + SOON;
        while !done(&seen) {
            let late = self.0.1.wait_until(&mut seen, until).timed_out();
            assert!(!late, "{} frames, {} flushed", seen.frames, seen.flushed);
        }
    }
    fn score(&self) -> Score {
        let me = self.clone();
        Box::new(move |f| {
            assert_eq!(f.len(), FRAME);
            let mut seen = me.0.0.lock();
            if f.iter().any(|s| *s != 0) {
                seen.frames += 1
            } else {
                seen.flushed += 1
            }
            me.0.1.notify_all();
            Ok(f32::from(f[0]) / 1000.0)
        })
    }
}

struct Rig {
    bed: TestBed,
    model: Model,
    word: WakeWord,
    on_wake: OnWake,
    wakes: Receiver<f32>,
    fed: usize,
}
impl Rig {
    /// `voice` stands for the speaker model: it gets the clip and returns the vector.
    fn build(
        voice: impl Fn(&[i16]) -> Res<Vec<f32>> + Send + Sync + 'static,
        load: impl Fn(&Model) -> Res<Score> + Send + Sync + 'static,
    ) -> Self {
        Self::with_speaker(Box::new(voice), load)
    }
    fn with_speaker(
        speaker: Box<dyn crate::voiceprint::Speaker>,
        load: impl Fn(&Model) -> Res<Score> + Send + Sync + 'static,
    ) -> Self {
        let (bed, model, (tx, wakes)) = (TestBed::new(), Model::default(), channel());
        let voice = Arc::new(Voiceprint::new(bed.core.clone(), speaker));
        let enrolment = Arc::new(Enrolment::new(bed.core.clone(), bed.services.clone(), voice.clone()));
        let own = model.clone();
        let word = WakeWord::with(bed.core.clone(), voice, enrolment, Box::new(move || load(&own)));
        let on_wake: OnWake = Arc::new(move |s| tx.send(s).unwrap());
        Self { bed, model, word, on_wake, wakes, fed: 0 }
    }
    fn new() -> Self {
        Self::build(|_| panic!("no voice check without a profile"), |m| Ok(m.score()))
    }
    /// With the profile (1, 0) on disk.
    fn owned(voice: impl Fn(&[i16]) -> Res<Vec<f32>> + Send + Sync + 'static) -> Self {
        let rig = Self::build(voice, |m| Ok(m.score()));
        write_profile(&rig.bed, "owner", json!({"centroid_embedding": [1.0, 0.0]}));
        rig
    }
    fn start(self) -> Self {
        self.word.start(self.on_wake.clone());
        self
    }
    /// Feeds frames in microphone blocks plus a marker, and waits until the thread has seen them.
    fn play(&mut self, frames: &[(f32, bool)]) {
        for (score, loud) in frames.iter().chain(&[(MISS, true)]) {
            frame(*score, *loud).chunks(512).for_each(|b| self.word.feed(b));
        }
        self.fed += frames.len() + 1;
        let fed = self.fed;
        self.model.wait(|s| s.frames >= fed);
    }
    fn hit(&mut self) {
        self.word.feed(&[frame(HIT, true), frame(HIT, true)].concat());
        assert_eq!(self.wakes.recv_timeout(SOON), Ok(HIT));
        self.fed += 2;
    }
    fn quiet(&self) -> bool {
        self.wakes.try_recv().is_err()
    }
    fn statuses(&self) -> Vec<WakeState> {
        let seen = self.bed.seen(EventKind::WakeStatus).into_iter();
        seen.filter_map(|e| if let Event::WakeStatus { status } = e { Some(status) } else { None }).collect()
    }
    fn wait_status(&self, want: WakeState) {
        let until = Instant::now() + SOON;
        while self.statuses().last() != Some(&want) {
            assert!(Instant::now() < until, "{:?}", self.statuses());
            std::thread::yield_now();
        }
    }
    /// The wake thread holds a clone of Inner.
    fn wait_thread_gone(&self) {
        let until = Instant::now() + SOON;
        while Arc::strong_count(&self.word.0) > 1 {
            assert!(Instant::now() < until, "the wake thread is still there");
            std::thread::yield_now();
        }
    }
}
impl Drop for Rig {
    fn drop(&mut self) {
        self.word.stop();
    }
}

#[test]
fn two_frames_in_a_row_are_needed() {
    let mut rig = Rig::new().start();
    rig.play(&[(HIT, true), (MISS, true), (HIT, true), (MISS, true)]);
    assert!(rig.quiet());
    rig.hit();
    assert_eq!((rig.word.status(), rig.statuses().last()), (WakeState::Ready, Some(&WakeState::Ready)));
}

#[test]
fn the_threshold_is_inclusive() {
    let mut rig = Rig::new().start();
    rig.play(&[(0.037, true); 3]);
    assert!(rig.quiet());
    rig.word.feed(&[frame(0.038, true), frame(0.038, true)].concat());
    assert_eq!(rig.wakes.recv_timeout(SOON), Ok(0.038));
}

#[test]
fn quiet_audio_never_wakes_but_the_window_remembers_speech() {
    let mut rig = Rig::new().start();
    for _ in 0..3 {
        rig.word.feed(&frame(HIT, false));
    }
    rig.model.wait(|s| s.frames == 3);
    rig.fed = 3;
    rig.play(&[]); // the loud marker
    assert!(rig.quiet());
    rig.word.feed(&[frame(HIT, false), frame(HIT, false)].concat());
    assert_eq!(rig.wakes.recv_timeout(SOON), Ok(HIT));
}

#[test]
fn cooldown_and_flush_after_a_wake() {
    let mut rig = Rig::new().start();
    rig.hit();
    rig.model.wait(|s| s.flushed == 2 * FLUSH); // after loading and after the wake
    rig.bed.time.advance(1.0);
    rig.play(&[(HIT, true), (HIT, true)]);
    assert!(rig.quiet());
    rig.bed.time.advance(0.3);
    rig.hit();
}

#[test]
fn the_queue_drops_the_oldest() {
    let run = Run::default();
    (0..70).for_each(|i| run.push(vec![i]));
    let q = run.queue.lock();
    assert_eq!((q.blocks.len(), q.blocks[0][0], q.blocks[QUEUE - 1][0]), (QUEUE, 10, 69));
}

#[test]
fn the_thread_exists_only_between_start_and_stop() {
    let mut rig = Rig::new();
    assert_eq!((Arc::strong_count(&rig.word.0), rig.word.status()), (1, WakeState::Off));
    rig.word.feed(&frame(HIT, true)); // ignored
    rig.word.stop();
    rig = rig.start();
    rig.word.start(rig.on_wake.clone());
    assert_eq!(Arc::strong_count(&rig.word.0), 2); // still one thread
    rig.play(&[]);
    rig.word.stop();
    rig.wait_thread_gone();
    assert_eq!(rig.statuses(), [WakeState::Loading, WakeState::Ready, WakeState::Off]);
    rig = rig.start();
    rig.hit();
}

#[test]
fn a_stop_during_loading_never_reports_ready() {
    let (go, gate) = channel::<()>();
    let gate = Mutex::new(gate);
    let rig = Rig::build(
        |_| Ok(vec![]),
        move |m| {
            let _ = gate.lock().recv();
            Ok(m.score())
        },
    )
    .start();
    assert_eq!(rig.word.status(), WakeState::Loading);
    rig.word.stop();
    go.send(()).unwrap();
    rig.wait_thread_gone();
    assert_eq!(rig.statuses(), [WakeState::Loading, WakeState::Off]);
    assert_eq!(rig.model.0.0.lock().flushed, 0);
}

#[test]
fn a_model_that_fails_is_unavailable_until_it_loads() {
    let broken = Arc::new(Mutex::new(true));
    let own = broken.clone();
    let mut rig = Rig::build(
        |_| Ok(vec![]),
        move |m| if *own.lock() { Err(user!("alfred.onnx is missing")) } else { Ok(m.score()) },
    )
    .start();
    rig.wait_status(WakeState::Unavailable);
    rig.wait_thread_gone();
    rig.word.feed(&frame(HIT, true));
    rig.word.stop();
    assert_eq!(rig.word.status(), WakeState::Unavailable);
    *broken.lock() = false;
    rig = rig.start();
    rig.hit();
    assert_eq!(rig.statuses(), [WakeState::Loading, WakeState::Unavailable, WakeState::Ready]);
}

#[test]
fn a_model_that_breaks_while_listening_is_unavailable() {
    let rig = Rig::build(
        |_| Ok(vec![]),
        |_| Ok(Box::new(|f: &[i16]| if f[0] == 0 { Ok(0.0) } else { Err(AlfredError::internal("broken")) })),
    )
    .start();
    rig.word.feed(&frame(HIT, true));
    rig.wait_status(WakeState::Unavailable);
    rig.wait_thread_gone();
}

#[test]
fn a_panic_while_listening_is_unavailable_and_can_be_restarted() {
    let first = Mutex::new(true);
    let mut rig = Rig::build(
        |_| Ok(vec![]),
        move |m| {
            let broken = std::mem::replace(&mut *first.lock(), false);
            if broken { Ok(Box::new(|_: &[i16]| panic!("model bug"))) } else { Ok(m.score()) }
        },
    )
    .start();
    rig.wait_status(WakeState::Unavailable);
    rig = rig.start();
    rig.hit();
}

/// Only counts hold calls: true loads, false lets go.
struct Holds(Arc<Mutex<Vec<bool>>>);
impl crate::voiceprint::Speaker for Holds {
    fn embed(&self, _: &[i16]) -> Res<Vec<f32>> {
        Ok(vec![1.0, 0.0])
    }
    fn hold(&self, on: bool) {
        self.0.lock().push(on);
    }
}

#[test]
fn an_old_thread_does_not_drop_the_speaker_model_of_the_new_one() {
    let holds = Arc::<Mutex<Vec<bool>>>::default();
    let mut rig = Rig::with_speaker(Box::new(Holds(holds.clone())), |m| Ok(m.score()));
    write_profile(&rig.bed, "owner", json!({"centroid_embedding": [1.0, 0.0]}));
    let (entered, go, wait) = held();
    rig.word.start(Arc::new(move |_| wait()));
    rig.play(&[(MISS, true); 3]); // enough audio for a voice check
    rig.word.feed(&[frame(HIT, true), frame(HIT, true)].concat());
    entered.recv_timeout(SOON).unwrap();
    rig.word.stop();
    rig = rig.start();
    rig.wait_status(WakeState::Ready);
    go.send(()).unwrap();
    let until = Instant::now() + SOON;
    while Arc::strong_count(&rig.word.0) > 2 {
        assert!(Instant::now() < until, "the old thread is still there");
        std::thread::yield_now();
    }
    assert_eq!(*holds.lock(), [true, true]);
    rig.word.stop();
    rig.wait_thread_gone();
    assert_eq!(*holds.lock(), [true, true, false]);
}

#[test]
fn another_voice_does_not_wake() {
    let (tx, clips) = channel();
    let mut rig = Rig::owned(move |clip| {
        tx.send(clip.len()).unwrap();
        Ok(vec![0.0, 1.0])
    })
    .start();
    rig.play(&[(MISS, true), (MISS, true), (HIT, true), (HIT, true)]);
    assert!(rig.quiet());
    assert_eq!(clips.try_iter().collect::<Vec<_>>(), [4 * FRAME]);
}

#[test]
fn the_owner_wakes_after_one_voice_check() {
    let (tx, clips) = channel();
    let mut rig = Rig::owned(move |clip| {
        tx.send(clip.len()).unwrap();
        Ok(vec![1.0, 0.0])
    })
    .start();
    rig.play(&[(MISS, true); 15]); // in halves: the queue holds 60 blocks
    rig.play(&[(MISS, true); 15]);
    rig.hit();
    assert_eq!(clips.try_iter().collect::<Vec<_>>(), [WINDOW * FRAME]); // the last 1.5 s
}

/// A function that says when it is entered and then waits to be let go.
fn held() -> (Receiver<()>, Sender<()>, impl Fn() + Send + Sync) {
    let ((entered_tx, entered), (go, gate)) = (channel(), channel::<()>());
    let gate = Mutex::new(gate);
    let wait = move || {
        let _ = entered_tx.send(());
        let _ = gate.lock().recv_timeout(SOON);
    };
    (entered, go, wait)
}

#[test]
fn no_wake_after_a_stop_during_the_voice_check() {
    let (entered, go, wait) = held();
    let rig = Rig::owned(move |_| {
        wait();
        Ok(vec![1.0, 0.0])
    })
    .start();
    rig.word.feed(&[frame(MISS, true), frame(MISS, true), frame(HIT, true), frame(HIT, true)].concat());
    entered.recv_timeout(SOON).unwrap();
    rig.word.stop();
    go.send(()).unwrap();
    rig.wait_thread_gone();
    assert!(rig.quiet());
}

#[test]
fn a_restart_while_the_old_thread_is_busy_works() {
    let (entered, go, wait) = held();
    let mut rig = Rig::new();
    rig.word.start(Arc::new(move |_| wait()));
    rig.word.feed(&[frame(HIT, true), frame(HIT, true)].concat());
    entered.recv_timeout(SOON).unwrap();
    rig.word.stop(); // as a wake handler does
    rig.fed = 2;
    rig = rig.start();
    rig.play(&[(HIT, true), (HIT, true)]); // the cooldown is shared by both runs
    assert!(rig.quiet());
    go.send(()).unwrap();
    rig.bed.time.advance(2.0);
    rig.hit();
    assert_eq!(rig.word.status(), WakeState::Ready);
}

#[test]
fn nothing_wakes_while_enrolment_records() {
    let (entered, go, wait) = held();
    let mut rig = Rig::owned(|_| Ok(vec![1.0, 0.0])).start();
    let (enrolment, wait) = (rig.word.0.enrolment.clone(), Mutex::new(wait));
    // the first progress event of a run holds that run
    rig.bed.core.bus.subscribe(&[EventKind::EnrolVoiceProgress], Arc::new(move |_| wait.lock()())).forever();
    enrolment.listen();
    let bus = rig.bed.core.bus.clone();
    let run = std::thread::spawn(move || bus.publish(Event::EnrolVoiceRequested));
    entered.recv_timeout(SOON).unwrap();
    assert!(enrolment.active());
    rig.play(&[(MISS, true); 3]);
    rig.play(&[(HIT, true), (HIT, true)]);
    assert!(rig.quiet());
    go.send(()).unwrap();
    run.join().unwrap();
    rig.bed.time.advance(2.0);
    rig.play(&[(MISS, true); 3]); // enough audio for a voice check
    rig.hit();
}

#[test]
fn a_panicking_handler_does_not_end_the_thread() {
    let mut rig = Rig::new();
    let (tx, calls) = channel();
    rig.word.start(Arc::new(move |s| {
        tx.send(s).unwrap();
        panic!("handler bug");
    }));
    rig.word.feed(&[frame(HIT, true), frame(HIT, true)].concat());
    assert_eq!(calls.recv_timeout(SOON), Ok(HIT));
    rig.fed = 2;
    rig.model.wait(|s| s.flushed == 2 * FLUSH);
    rig.play(&[]);
}

#[test]
fn the_real_models_load_and_stay_quiet_on_noise() {
    let bed = TestBed::new();
    let voice = Arc::new(Voiceprint::new(bed.core.clone(), Box::new(Campplus::new(&bed.core.paths))));
    let enrolment = Arc::new(Enrolment::new(bed.core.clone(), bed.services.clone(), voice.clone()));
    let word = WakeWord::new(bed.core.clone(), voice, enrolment);
    let (tx, wakes) = channel();
    word.start(Arc::new(move |s| tx.send(s).unwrap()));
    let until = Instant::now() + Duration::from_secs(60);
    while word.status() == WakeState::Loading {
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    assert_eq!(word.status(), WakeState::Ready);
    crate::features::signal(20 * FRAME).chunks(512).for_each(|b| word.feed(b));
    word.stop();
    assert!(wakes.try_recv().is_err());
}

#[test]
fn the_model_is_loaded_once_for_many_sleeps() {
    let loads = Arc::new(Mutex::new(0));
    let own = loads.clone();
    let mut rig = Rig::build(
        |_| Ok(vec![]),
        move |m| {
            *own.lock() += 1;
            Ok(m.score())
        },
    );
    for _ in 0..3 {
        rig = rig.start();
        rig.hit();
        rig.word.stop();
        rig.wait_thread_gone();
        rig.bed.time.advance(2.0); // the cooldown
    }
    assert_eq!(*loads.lock(), 1);
}

#[test]
fn the_voice_check_leaves_out_the_quiet_around_the_phrase() {
    let level = |l: f64| (l, vec![l as i16; 2]);
    let clip = |levels: &[f64]| voiced(levels.iter().map(|l| level(*l)).collect());
    assert_eq!(clip(&[9.0, 8.0, 7.0, 900.0, 5.0, 800.0, 6.0, 4.0]), [7, 7, 900, 900, 5, 5, 800, 800, 6, 6]);
    assert_eq!(clip(&[900.0, 800.0]), [900, 900, 800, 800]);
    assert!(clip(&[]).is_empty());
}
