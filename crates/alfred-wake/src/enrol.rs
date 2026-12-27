//! EnrolVoiceRequested -> clips from the open microphone -> a saved profile and wake layer.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use alfred_core::audio::MicSource;
use alfred_core::bus::{Event, EventKind};
use alfred_core::{Core, ErrorKind, Res, Services, bail};
use parking_lot::Mutex;

use crate::head::{Head, MIN_OTHER, learn, other_talk};
use crate::voiceprint::{RATE, Voiceprint, check_sample};

const CLIPS: usize = 8;

pub struct Enrolment {
    core: Arc<Core>,
    services: Arc<Services>,
    voice: Arc<Voiceprint>,
    /// The wake thread scores with it too, so a new one counts at once.
    pub head: Arc<Mutex<Option<Head>>>,
    clip: usize,
    wait: Duration,
    busy: AtomicBool,
}

/// One run and whether its last event is out. Ends the run however it ends, also when the worker
/// could not start or panicked: the settings sheet waits for a done event.
struct Run(Arc<Enrolment>, bool);
impl Drop for Run {
    fn drop(&mut self) {
        if !self.1 {
            self.0.say(0, "Voice enrolment failed.".into(), true, false);
        }
        self.0.busy.store(false, Ordering::Release);
    }
}

impl Enrolment {
    pub fn new(core: Arc<Core>, services: Arc<Services>, voice: Arc<Voiceprint>) -> Self {
        let head = Arc::new(Mutex::new(Head::load(&core.paths)));
        Self { core, services, voice, head, clip: 2 * RATE, wait: Duration::from_secs(6), busy: false.into() }
    }

    /// True while the phrase is being recorded: it is not spoken to Alfred.
    pub fn active(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }

    pub fn listen(self: &Arc<Self>) {
        let me = self.clone();
        let start = move |_: &Event| {
            if !me.busy.swap(true, Ordering::AcqRel) {
                let mut run = Run(me.clone(), false);
                let work = move || {
                    run.0.run();
                    run.1 = true;
                };
                me.core.workers.spawn("enrol", Box::new(work));
            }
        };
        self.core.bus.subscribe(&[EventKind::EnrolVoiceRequested], Arc::new(start)).forever();
    }

    fn say(&self, step: usize, message: String, done: bool, ok: bool) {
        let (step, total) = (step as u32, CLIPS as u32);
        self.core.bus.publish(Event::EnrolVoiceProgress { step, total, message, done, ok });
    }

    fn run(&self) {
        match self.flow() {
            Ok(end) => self.say(CLIPS, end, true, true),
            Err(e) if e.kind == ErrorKind::User => self.say(0, e.say, true, false),
            Err(e) => {
                log::error!("voice enrolment failed: {e}");
                self.say(0, "Voice enrolment failed.".into(), true, false);
            }
        }
    }

    /// How it ended, for the user.
    fn flow(&self) -> Res<String> {
        let Some(mic) = self.services.audio_in.get().filter(|m| m.is_open()) else {
            bail!("The microphone is off. Unmute or wake me, then try again.");
        };
        let name = self.core.config.assistant_name();
        let (mut clips, mut retries, mut note) = (vec![], 0, String::new());
        while clips.len() < CLIPS {
            let step = clips.len() + 1;
            self.say(step, format!("{note}Sample {step} of {CLIPS}. Say 'Hey {name}' now."), false, false);
            let Some(clip) = self.record(&*mic) else {
                bail!("I got no audio from the microphone.");
            };
            note.clear();
            if let Some(problem) = check_sample(&clip) {
                retries += 1;
                if retries >= 3 {
                    bail!("{problem}");
                }
                note = format!("{problem} ");
            } else {
                clips.push(clip);
            }
        }
        self.voice.enrol(&self.core.config.user_name(), &clips)?;
        // the profile is good without the wake layer, but he hardly wakes then
        let missing = "Voice profile saved. I could not learn the wake word";
        let Some(other) = other_talk(&self.core.paths) else {
            return Ok(format!("{missing}: I need {MIN_OTHER} recordings of other talk."));
        };
        self.say(CLIPS, "Learning how you say it. This can take a minute.".into(), false, false);
        Ok(match learn(&self.core.paths, &clips, &other) {
            Ok(head) => {
                *self.head.lock() = Some(head);
                "Voice profile saved.".into()
            }
            Err(e) => {
                log::warn!("wake.head not trained: {e}");
                format!("{missing}.")
            }
        })
    }

    /// One whole clip, or None when the microphone did not deliver it in time.
    fn record(&self, mic: &dyn MicSource) -> Option<Vec<i16>> {
        let (tx, rx) = mpsc::channel();
        let _tap = mic.add_tap(Arc::new(move |pcm: &[i16]| {
            let _ = tx.send(pcm.to_vec());
        }));
        let (until, mut clip) = (Instant::now() + self.wait, vec![]);
        while clip.len() < self.clip {
            clip.extend(rx.recv_timeout(until.saturating_duration_since(Instant::now())).ok()?);
        }
        clip.truncate(self.clip);
        Some(clip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voiceprint::fakes::{at, clip, voice};
    use alfred_core::audio::{ChunkFn, TapFn};
    use alfred_core::platform::Guarded;
    use alfred_core::testkit::TestBed;
    use std::collections::VecDeque;

    /// Gives the next planned clip to each tap, in blocks of 512.
    struct FakeMic {
        clips: Mutex<VecDeque<Vec<i16>>>,
        open: bool,
        live_taps: Arc<Mutex<i32>>,
        on_ask: Box<dyn Fn() + Send + Sync>,
    }
    impl MicSource for FakeMic {
        fn open(&self, _: ChunkFn) {}
        fn close(&self) {}
        fn reopen(&self) {}
        fn is_open(&self) -> bool {
            (self.on_ask)();
            self.open
        }
        fn add_tap(&self, f: TapFn) -> Guarded {
            let data = self.clips.lock().pop_front().unwrap_or_default();
            data.chunks(512).for_each(|block| f(block));
            *self.live_taps.lock() += 1;
            let live = self.live_taps.clone();
            Guarded { undo: Some(Box::new(move || *live.lock() -= 1)) }
        }
        fn device_name(&self) -> String {
            String::new()
        }
    }

    type Step = (u32, String, bool, bool);
    fn steps(bed: &TestBed) -> Vec<Step> {
        let seen = bed.seen(EventKind::EnrolVoiceProgress).into_iter();
        seen.map(|e| match e {
            Event::EnrolVoiceProgress { step, total: 8, message, done, ok } => (step, message, done, ok),
            other => panic!("{other:?}"),
        })
        .collect()
    }
    fn flow(bed: &TestBed) -> Arc<Enrolment> {
        let voice = voice(bed, &[(1, at(1.0)), (2, at(0.0))]);
        let mut e = Enrolment::new(bed.core.clone(), bed.services.clone(), voice);
        (e.clip, e.wait) = (8000, Duration::from_millis(20));
        let e = Arc::new(e);
        e.listen();
        e
    }
    fn run(clips: &[Vec<i16>], open: bool) -> (TestBed, Vec<Step>) {
        let (bed, live) = (TestBed::new(), Arc::new(Mutex::new(0)));
        bed.core.config.set("user_name", "Bruce".into()).unwrap();
        bed.services.audio_in.set(Arc::new(FakeMic {
            clips: Mutex::new(clips.to_vec().into()),
            open,
            live_taps: live.clone(),
            on_ask: Box::new(|| {}),
        }));
        let e = flow(&bed);
        bed.core.bus.publish(Event::EnrolVoiceRequested);
        assert!(!e.active() && *live.lock() == 0);
        let steps = steps(&bed);
        (bed, steps)
    }
    fn numbers(steps: &[Step]) -> Vec<u32> {
        steps.iter().map(|s| s.0).collect()
    }

    #[test]
    fn records_every_clip_and_saves() {
        let (bed, got) = run(&vec![clip(0.6, 2000, 1); CLIPS], true); // longer than needed: cut
        assert_eq!(numbers(&got), [1, 2, 3, 4, 5, 6, 7, 8, 8]);
        assert_eq!(got[0].1, "Sample 1 of 8. Say 'Hey Alfred' now.");
        let end = "Voice profile saved. I could not learn the wake word: I need 20 recordings of other talk.";
        assert_eq!(got[8], (8, end.into(), true, true));
        assert!(got[..8].iter().all(|s| !s.2 && !s.3));
        assert!(bed.core.paths.voice_profiles_dir().join("bruce.json").is_file());
    }

    #[test]
    fn repeats_a_bad_clip_and_gives_up_after_three() {
        let (good, quiet) = (clip(0.5, 2000, 1), clip(0.5, 5, 1));
        let mut clips = vec![good; CLIPS + 1];
        clips[1] = quiet.clone();
        let (_, got) = run(&clips, true);
        assert_eq!(numbers(&got), [1, 2, 2, 3, 4, 5, 6, 7, 8, 8]);
        assert_eq!(
            got[2].1,
            "I could not hear that. Speak up a little. Sample 2 of 8. Say 'Hey Alfred' now."
        );
        assert!(got[3].1.starts_with("Sample 3") && got[9].3);
        let (_, got) = run(&vec![quiet; 5], true);
        assert_eq!(numbers(&got), [1, 1, 1, 0]);
        assert_eq!(got[3], (0, "I could not hear that. Speak up a little.".into(), true, false));
    }

    #[test]
    fn failures_end_with_a_sentence_and_no_profile() {
        let (one, other) = (clip(0.5, 2000, 1), clip(0.5, 2000, 2));
        for (clips, open, want) in [
            (vec![], false, "The microphone is off."),
            (vec![], true, "I got no audio"),
            (
                [vec![one.clone(), other], vec![one.clone(); CLIPS - 2]].concat(),
                true,
                "Those samples do not sound like the same voice.",
            ),
            (
                [vec![clip(0.5, 2000, 9)], vec![one; CLIPS - 1]].concat(),
                true,
                "The voice model is not available.",
            ),
        ] {
            let (bed, got) = run(&clips, open);
            let last = got.last().unwrap();
            assert!(last.0 == 0 && last.1.starts_with(want) && last.2 && !last.3, "{last:?}");
            assert_eq!(got.iter().filter(|s| s.2).count(), 1);
            assert!(!bed.core.paths.voice_profiles_dir().exists());
        }
        let bed = TestBed::new(); // no microphone service at all
        let _e = flow(&bed);
        bed.core.bus.publish(Event::EnrolVoiceRequested);
        assert!(steps(&bed)[0].1.starts_with("The microphone is off."));
    }

    #[test]
    fn a_panic_still_ends_the_run_with_a_sentence() {
        let bed = TestBed::new();
        bed.services.audio_in.set(Arc::new(FakeMic {
            clips: Mutex::default(),
            open: true,
            live_taps: Arc::default(),
            on_ask: Box::new(|| panic!("driver bug")),
        }));
        let e = flow(&bed);
        bed.core.bus.publish(Event::EnrolVoiceRequested); // the bus catches what the inline worker lets through
        assert_eq!(steps(&bed), [(0, "Voice enrolment failed.".into(), true, false)]);
        assert!(!e.active());
    }

    #[test]
    fn a_second_request_during_a_run_is_ignored() {
        let bed = TestBed::new();
        let bus = bed.core.bus.clone();
        bed.services.audio_in.set(Arc::new(FakeMic {
            clips: Mutex::default(),
            open: false,
            live_taps: Arc::default(),
            on_ask: Box::new(move || bus.publish(Event::EnrolVoiceRequested)),
        }));
        let _e = flow(&bed);
        bed.core.bus.publish(Event::EnrolVoiceRequested);
        assert_eq!(steps(&bed).len(), 1);
        bed.core.bus.publish(Event::EnrolVoiceRequested); // and the next one is not
        assert_eq!(steps(&bed).len(), 2);
    }
}
