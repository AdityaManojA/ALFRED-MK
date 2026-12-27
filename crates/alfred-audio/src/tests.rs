//! Everything against a fake sound system: a test plays the part of the audio thread.
use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use alfred_core::audio::{AudioDevices, ChunkFn, DeviceKind, MicSource, SpeakerSink};
use alfred_core::testkit::{FakeTime, TestBed};
use alfred_core::{AlfredError, Core, Event, EventKind, Res, Tunables, json};
use parking_lot::Mutex;

use crate::backend::{Backend, Format, MakePump, Pump, Trouble, TroubleFn};
use crate::devices::{Devices, level, resolve};
use crate::engine::Engine;
use crate::mic::Mic;
use crate::resample::Converter;
use crate::speaker::Speaker;

struct FakeStream {
    device: Option<String>,
    pump: Mutex<Pump>,
    trouble: Mutex<TroubleFn>,
    running: Arc<AtomicBool>,
}
impl FakeStream {
    fn feed(&self, data: &[f32]) {
        match &mut *self.pump.lock() {
            Pump::In(f) => f(data),
            Pump::Out(_) => panic!("not a microphone"),
        }
    }
    fn feed_pcm(&self, pcm: &[i16]) {
        self.feed(&pcm.iter().map(|&s| f32::from(s) / 32768.0).collect::<Vec<_>>());
    }
    /// What the device plays for the next n values, prefilled with noise.
    fn pull_f32(&self, n: usize) -> Vec<f32> {
        let mut out = vec![0.7; n];
        match &mut *self.pump.lock() {
            Pump::Out(f) => f(&mut out, 0.05),
            Pump::In(_) => panic!("not a speaker"),
        }
        out
    }
    fn pull(&self, n: usize) -> Vec<i16> {
        self.pull_f32(n).iter().map(|x| (x * 32768.0) as i16).collect()
    }
    fn trouble(&self, t: Trouble) {
        (self.trouble.lock())(t)
    }
    fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}
struct Running(Arc<AtomicBool>);
impl Drop for Running {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst)
    }
}
struct FakeBackend {
    inputs: Mutex<Vec<String>>,
    outputs: Mutex<Vec<String>>,
    /// Devices that will not open; "" is the default one.
    broken: Mutex<Vec<&'static str>>,
    format: Mutex<Format>,
    streams: Mutex<Vec<Arc<FakeStream>>>,
    /// The next default_name() panics.
    asserts: AtomicBool,
}
impl FakeBackend {
    fn stream(&self, i: usize) -> Arc<FakeStream> {
        self.streams.lock()[i].clone()
    }
    fn opened(&self) -> usize {
        self.streams.lock().len()
    }
}
impl Backend for FakeBackend {
    fn names(&self, kind: DeviceKind) -> Res<Vec<String>> {
        let list = if kind == DeviceKind::Input { &self.inputs } else { &self.outputs };
        let list = list.lock().clone();
        if list.is_empty() { Err(AlfredError::user("no sound system")) } else { Ok(list) }
    }
    fn default_name(&self, kind: DeviceKind) -> Option<String> {
        assert!(!self.asserts.swap(false, Ordering::SeqCst), "the sound library asserts");
        self.names(kind).ok()?.into_iter().next()
    }
    fn open(
        &self,
        _kind: DeviceKind,
        device: Option<&str>,
        make: MakePump,
        trouble: TroubleFn,
    ) -> Res<Box<dyn Any>> {
        if self.broken.lock().contains(&device.unwrap_or("")) {
            return Err(AlfredError::user("error -9986"));
        }
        let format = *self.format.lock();
        let running = Arc::new(AtomicBool::new(true));
        self.streams.lock().push(Arc::new(FakeStream {
            device: device.map(str::to_owned),
            pump: Mutex::new(make(format)?),
            trouble: Mutex::new(trouble),
            running: running.clone(),
        }));
        Ok(Box::new(Running(running)))
    }
}

struct Rig {
    bed: TestBed,
    core: Arc<Core>,
    time: Arc<FakeTime>,
    sound: Arc<FakeBackend>,
    engine: Arc<Engine>,
    mic: Mic,
    speaker: Speaker,
    drains: Arc<AtomicUsize>,
}
fn rig_with(rate: u32, channels: usize, tune: impl FnOnce(&mut Tunables)) -> Rig {
    let bed = TestBed::new();
    let c = &bed.core;
    let mut tunables = Tunables::default();
    tune(&mut tunables);
    let core = Arc::new(Core {
        paths: c.paths.clone(),
        config: c.config.clone(),
        store: c.store.clone(),
        bus: c.bus.clone(),
        net: c.net.clone(),
        proc: c.proc.clone(),
        clock: c.clock.clone(),
        timers: c.timers.clone(),
        workers: c.workers.clone(),
        cache: alfred_core::cache::Cache::new(c.clock.clone()),
        meter: c.meter.clone(),
        guard: alfred_core::guard::Guard::new(c.paths.clone()),
        tunables,
        ask_box: Default::default(),
    });
    let list = |names: &[&str]| Mutex::new(names.iter().map(|n| n.to_string()).collect());
    let sound = Arc::new(FakeBackend {
        inputs: list(&["Built-in Mic", "USB Mic", "USB Mic"]),
        outputs: list(&["Built-in Out", "Headphones"]),
        broken: Mutex::default(),
        format: Mutex::new(Format { rate, channels }),
        streams: Mutex::default(),
        asserts: AtomicBool::default(),
    });
    let engine = Engine::new(core.clone(), sound.clone());
    let speaker = Speaker::new(core.clone(), engine.clone());
    let drains = Arc::new(AtomicUsize::new(0));
    let count = drains.clone();
    let on_drained: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
    });
    speaker.on_drained(on_drained.clone());
    speaker.on_drained(on_drained); // twice is once
    let mic = Mic::new(core.clone(), engine.clone());
    Rig { time: bed.time.clone(), bed, core, sound, engine, mic, speaker, drains }
}
fn mic_rig() -> Rig {
    rig_with(16_000, 1, |_| {})
}
fn speaker_rig(prebuffer: usize) -> Rig {
    let rig = rig_with(24_000, 1, |t| t.out_prebuffer_samples = prebuffer);
    rig.speaker.open();
    rig.engine.settle();
    rig
}
impl Rig {
    fn status(&self) -> (String, String, bool, String) {
        match self.bed.seen(EventKind::AudioStatus).pop() {
            Some(Event::AudioStatus { input, output, ok, detail }) => (input, output, ok, detail),
            other => panic!("no AudioStatus: {other:?}"),
        }
    }
    fn drained(&self) -> usize {
        self.engine.settle();
        self.drains.load(Ordering::SeqCst)
    }
    /// Lets the timers of this long run, and what they posted.
    fn pass(&self, secs: f64) {
        self.time.advance(secs);
        self.engine.settle();
    }
    fn set(&self, key: &str, name: &str) {
        self.core.config.set(key, json!(name)).unwrap();
    }
}

type Heard = Arc<Mutex<Vec<(Vec<i16>, f32)>>>;
fn listener() -> (Heard, ChunkFn) {
    let heard = Heard::default();
    let log = heard.clone();
    (heard, Arc::new(move |pcm, level| log.lock().push((pcm.to_vec(), level))))
}
fn sine(hz: f32, rate: u32, n: usize, amp: f32) -> Vec<f32> {
    (0..n).map(|i| (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin() * amp).collect()
}
fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
}
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-3
}

// ---- devices ----
#[test]
fn level_formula() {
    for (rms, want) in [(0, 0.0), (60, 0.0), (1330, 0.5), (2600, 1.0), (30000, 1.0)] {
        assert!((level(&[rms; 512]) - want).abs() < 1e-6, "{rms}");
    }
    assert_eq!(level(&[]), 0.0);
}

#[test]
fn names_are_listed_once_and_matched() {
    let rig = mic_rig();
    let devices = Devices(rig.sound.clone());
    assert_eq!(devices.list(DeviceKind::Input).unwrap(), ["Built-in Mic", "USB Mic"]);
    assert_eq!(devices.list(DeviceKind::Output).unwrap(), ["Built-in Out", "Headphones"]);
    rig.sound.inputs.lock().clear();
    assert!(devices.list(DeviceKind::Input).is_err());

    let names =
        ["Headphones (Bluetooth Hands-Free) v2", "Größe Größe Größe Größe Größe", "USB"].map(String::from);
    let pick = |saved| resolve(saved, &names);
    assert_eq!(pick("USB").as_deref(), Some("USB"));
    assert_eq!(pick("Headphones (Bluetooth Hands-Free)").as_deref(), Some(names[0].as_str()));
    assert_eq!(pick("Größe Größe Größe Größe Gxxxx").as_deref(), Some(names[1].as_str()));
    assert_eq!((pick(""), pick("US"), pick("Unplugged")), (None, None, None));
}

// ---- resampling ----
#[test]
fn converter_keeps_length_and_level() {
    assert!(Converter::new(16_000, 16_000).unwrap().is_none());
    assert!(Converter::new(0, 16_000).is_err());
    for (from, to) in
        [(48_000, 16_000), (44_100, 16_000), (24_000, 48_000), (24_000, 44_100), (8_000, 16_000)]
    {
        let mut c = Converter::new(from, to).unwrap().unwrap();
        let input = sine(440.0, from, from as usize, 0.5);
        let mut out = vec![];
        for part in input.chunks_exact(c.block_in) {
            let mut block = vec![0.0; c.block_out];
            c.convert(part, &mut block);
            out.extend(block);
        }
        assert!(out.len().abs_diff(to as usize) <= c.block_out, "{from}->{to}: {}", out.len());
        assert!((rms(&out[out.len() / 4..]) - 0.3536).abs() < 0.01, "{from}->{to}");
        c.convert(&[0.0; 3], &mut out); // a wrong size is silence, not a panic
        assert_eq!(rms(&out), 0.0);
    }
}

// ---- mic ----
#[test]
fn mic_opens_once_cuts_exact_blocks_and_reports() {
    let rig = mic_rig();
    let ((heard, on_chunk), tapped) = (listener(), Arc::new(Mutex::new(0)));
    let count = tapped.clone();
    let tap = rig.mic.add_tap(Arc::new(move |pcm| *count.lock() += pcm.len()));
    let _bad = rig.mic.add_tap(Arc::new(|_| panic!("a bad listener")));
    rig.mic.open(on_chunk);
    rig.mic.open(Arc::new(|_, _| panic!("the second open is a no-op")));
    rig.engine.settle();
    assert_eq!((rig.sound.opened(), rig.mic.is_open()), (1, true));
    assert_eq!(rig.mic.device_name(), "Built-in Mic");
    assert_eq!(rig.status(), ("Built-in Mic".into(), String::new(), true, String::new()));

    let stream = rig.sound.stream(0);
    stream.feed_pcm(&[1330; 500]);
    assert!(heard.lock().is_empty());
    stream.feed_pcm(&[1330; 600]); // 1100 so far: two blocks, 76 waiting
    assert_eq!(heard.lock().len(), 2);
    assert!(heard.lock().iter().all(|(pcm, l)| *pcm == [1330; 512] && near((*l).into(), 0.5)));
    assert_eq!((*tapped.lock(), near(rig.core.meter.mic().into(), 0.5)), (1024, true));
    drop(tap);
    stream.feed_pcm(&[0; 436]);
    assert_eq!((heard.lock().len(), *tapped.lock()), (3, 1024));
}

#[test]
fn mic_takes_any_device_format() {
    let rig = rig_with(48_000, 2, |_| {});
    let (heard, on_chunk) = listener();
    rig.mic.open(on_chunk);
    rig.engine.settle();
    // One second of a tone on the left channel only: mono is half as loud.
    let stereo: Vec<f32> = sine(440.0, 48_000, 48_000, 0.4).into_iter().flat_map(|x| [x, 0.0]).collect();
    for part in stereo.chunks(1024) {
        rig.sound.stream(0).feed(part);
    }
    let heard = heard.lock();
    assert_eq!(heard.len(), 16_000 / 512);
    assert!(heard.iter().all(|(pcm, _)| pcm.len() == 512));
    let tail: Vec<f32> = heard[8..].iter().flat_map(|(p, _)| p).map(|&s| f32::from(s) / 32768.0).collect();
    assert!((rms(&tail) - 0.1414).abs() < 0.005, "{}", rms(&tail));
}

#[test]
fn closed_mic_makes_no_callbacks_and_ends_the_thread() {
    let rig = mic_rig();
    let (heard, on_chunk) = listener();
    rig.mic.open(on_chunk);
    rig.engine.settle();
    let stream = rig.sound.stream(0);
    stream.feed_pcm(&[900; 512]);
    rig.mic.close();
    assert_eq!((rig.core.meter.mic(), rig.mic.is_open()), (0.0, false));
    stream.feed_pcm(&[900; 512]); // a late block
    rig.engine.settle();
    assert_eq!((heard.lock().len(), stream.running(), rig.core.meter.mic()), (1, false, 0.0));
    for _ in 0..200 {
        if !rig.engine.has_thread() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the audio thread is still there");
}

#[test]
fn mic_reopen_swaps_the_device_and_leaves_a_closed_one_closed() {
    let rig = mic_rig();
    let (heard, on_chunk) = listener();
    rig.mic.reopen(); // never opened
    rig.mic.open(on_chunk.clone());
    rig.engine.settle();
    rig.set("input_device", "USB Mic");
    rig.mic.reopen();
    rig.engine.settle();
    let (old, new) = (rig.sound.stream(0), rig.sound.stream(1));
    assert_eq!((old.running(), new.running(), new.device.as_deref()), (false, true, Some("USB Mic")));
    assert_eq!((rig.mic.device_name(), rig.status().0), ("USB Mic".into(), "USB Mic".into()));
    old.feed_pcm(&[200; 512]);
    new.feed_pcm(&[100; 512]);
    assert_eq!(heard.lock().iter().map(|(p, _)| p[0]).collect::<Vec<_>>(), [100]);
    rig.mic.close();
    rig.mic.reopen(); // the device changed while asleep
    rig.engine.settle();
    assert_eq!((rig.sound.opened(), rig.mic.is_open()), (2, false));
    rig.mic.open(on_chunk);
    rig.engine.settle();
    assert_eq!(rig.sound.opened(), 3);
}

#[test]
fn a_reopen_never_undoes_a_close_on_another_thread() {
    let rig = mic_rig();
    for _ in 0..500 {
        rig.mic.open(listener().1);
        std::thread::scope(|s| {
            s.spawn(|| rig.mic.reopen());
            s.spawn(|| rig.mic.close());
        });
        assert!(!rig.mic.is_open());
    }
    rig.engine.settle();
    assert!(rig.sound.streams.lock().iter().all(|s| !s.running()));
}

#[test]
fn a_panic_in_the_sound_library_does_not_end_the_audio_thread() {
    let rig = speaker_rig(1);
    rig.sound.asserts.store(true, Ordering::SeqCst);
    rig.sound.stream(0).trouble(Trouble::Rerouted);
    rig.engine.settle();
    rig.speaker.reopen();
    rig.engine.settle();
    rig.speaker.play(&[5]);
    assert_eq!((rig.sound.opened(), rig.sound.stream(1).pull(1)), (2, vec![5]));
    rig.sound.asserts.store(true, Ordering::SeqCst);
    rig.speaker.reopen();
    rig.speaker.play(&[5]);
    let drains = rig.drained(); // the failure ends what was waiting for the device
    assert_eq!((rig.status().2, rig.speaker.idle_since().is_some(), drains > 0), (false, true, true));
}

#[test]
fn mic_falls_back_to_the_default_then_fails_softly() {
    let rig = mic_rig();
    let (_, on_chunk) = listener();
    rig.set("input_device", "USB Mic");
    *rig.sound.broken.lock() = vec!["USB Mic"];
    rig.mic.open(on_chunk.clone());
    rig.engine.settle();
    assert_eq!((rig.mic.is_open(), rig.mic.device_name()), (true, "Built-in Mic".into()));
    rig.mic.close();
    *rig.sound.broken.lock() = vec!["USB Mic", ""];
    rig.mic.open(on_chunk.clone());
    rig.engine.settle();
    let (input, _, ok, detail) = rig.status();
    assert_eq!((input.as_str(), ok, rig.mic.is_open()), ("USB Mic", false, false));
    assert_eq!(detail, "Audio input is unavailable: error -9986");
    let count = rig.bed.seen(EventKind::AudioStatus).len();
    rig.mic.open(on_chunk); // no second try at once
    rig.engine.settle();
    assert_eq!(rig.bed.seen(EventKind::AudioStatus).len(), count);
    rig.sound.broken.lock().clear();
    rig.mic.reopen();
    rig.engine.settle();
    assert!(rig.mic.is_open() && rig.status().2);
}

#[test]
fn an_unplugged_mic_moves_to_the_default_device() {
    let rig = mic_rig();
    let (heard, on_chunk) = listener();
    rig.set("input_device", "USB Mic");
    rig.mic.open(on_chunk);
    rig.engine.settle();
    rig.sound.stream(0).feed_pcm(&[2000; 512]);
    rig.sound.inputs.lock().retain(|n| n != "USB Mic");
    rig.sound.stream(0).trouble(Trouble::Lost("the device went away".into()));
    rig.engine.settle();
    assert_eq!((rig.sound.opened(), rig.sound.stream(0).running()), (1, false));
    assert_eq!((rig.mic.is_open(), rig.core.meter.mic()), (true, 0.0));
    rig.pass(0.5);
    assert_eq!((rig.sound.opened(), rig.mic.is_open()), (2, true));
    assert_eq!(rig.status(), ("Built-in Mic".into(), String::new(), true, String::new()));
    rig.sound.stream(1).feed_pcm(&[100; 512]);
    assert_eq!(heard.lock().len(), 2);
}

#[test]
fn the_only_mic_comes_back_when_it_is_plugged_in_again() {
    let rig = mic_rig();
    rig.mic.open(listener().1);
    rig.engine.settle();
    *rig.sound.broken.lock() = vec![""];
    rig.sound.stream(0).trouble(Trouble::Lost("the device went away".into()));
    rig.engine.settle();
    for _ in 0..2 {
        rig.pass(0.5);
        assert!(rig.mic.is_open()); // still trying
    }
    rig.pass(0.5);
    assert_eq!((rig.status().2, rig.mic.is_open()), (false, false));
    let count = rig.bed.seen(EventKind::AudioStatus).len();
    for _ in 0..4 {
        rig.pass(5.0);
    }
    assert_eq!(rig.bed.seen(EventKind::AudioStatus).len(), count); // said once
    rig.sound.broken.lock().clear();
    rig.pass(5.0);
    assert_eq!((rig.sound.opened(), rig.mic.is_open(), rig.status().2), (2, true, true));
}

#[test]
fn a_waiting_retry_never_undoes_a_close_or_a_reopen() {
    let rig = mic_rig();
    let lose = |i: usize| {
        rig.sound.stream(i).trouble(Trouble::Lost("the device went away".into()));
        rig.engine.settle();
    };
    rig.mic.open(listener().1);
    rig.engine.settle();
    lose(0);
    rig.mic.reopen();
    rig.pass(10.0);
    assert_eq!((rig.sound.opened(), rig.sound.stream(1).running()), (2, true));
    lose(1);
    rig.mic.close();
    rig.pass(10.0);
    assert_eq!((rig.sound.opened(), rig.mic.is_open()), (2, false));
}

#[test]
fn a_new_format_rebuilds_the_stream_but_not_for_ever() {
    let rig = mic_rig();
    let (heard, on_chunk) = listener();
    rig.mic.open(on_chunk);
    rig.engine.settle();
    *rig.sound.format.lock() = Format { rate: 16_000, channels: 2 };
    rig.sound.stream(0).trouble(Trouble::Reshaped);
    rig.engine.settle();
    rig.sound.stream(1).feed_pcm(&[300; 1024]);
    assert_eq!((heard.lock().len(), rig.mic.is_open()), (1, true));
    rig.time.advance(10.0); // it settled, so the count starts again
    for i in 1..=4 {
        rig.sound.stream(i).trouble(Trouble::Reshaped);
        rig.engine.settle();
    }
    assert_eq!((rig.sound.opened(), rig.mic.is_open(), rig.status().2), (5, false, false));
}

// ---- speaker ----
#[test]
fn ring_keeps_order_and_prebuffers() {
    let rig = speaker_rig(4);
    let stream = rig.sound.stream(0);
    rig.speaker.play(&[1, 2]);
    assert_eq!(stream.pull(2), [0, 0]); // under the prebuffer
    assert_eq!(rig.speaker.idle_since(), None);
    rig.speaker.play(&[3, 4]);
    rig.speaker.play(&[5]);
    assert_eq!(stream.pull(3), [1, 2, 3]);
    assert_eq!(stream.pull(3), [4, 5, 0]);
    assert_eq!(stream.pull(2), [0, 0]);
}

#[test]
fn a_sound_effect_is_no_speech_and_gives_way_to_it() {
    let rig = speaker_rig(1);
    let stream = rig.sound.stream(0);
    rig.speaker.tick(vec![0.25; 3]);
    assert_eq!(stream.pull_f32(2), [0.25; 2]);
    assert_eq!(stream.pull_f32(2), [0.25, 0.0]);
    assert!(rig.speaker.idle_since().is_some() && rig.speaker.pending_s() == 0.0 && rig.drained() == 0);
    rig.speaker.tick(vec![0.25; 3]);
    rig.speaker.play(&[1, 2]);
    rig.speaker.tick(vec![0.25; 3]);
    assert_eq!(stream.pull(4), [1, 2, 0, 0]);
    assert_eq!(rig.drained(), 1);
}

#[test]
fn a_short_reply_starts_after_the_prebuffer_wait() {
    let rig = speaker_rig(3600);
    rig.speaker.play(&[7]);
    assert_eq!(rig.sound.stream(0).pull(1), [0]);
    rig.time.advance(0.13);
    assert_eq!(rig.sound.stream(0).pull(1), [7]);
}

#[test]
fn ring_drops_the_oldest_at_the_cap() {
    let rig = rig_with(4, 1, |t| (t.out_rate, t.out_queue_s, t.out_prebuffer_samples) = (4, 1.0, 1));
    rig.speaker.open();
    rig.engine.settle();
    for chunk in [&[1][..], &[2], &[3], &[4], &[5, 6]] {
        rig.speaker.play(chunk);
    }
    assert_eq!(rig.sound.stream(0).pull(5), [3, 4, 5, 6, 0]);
}

#[test]
fn drained_fires_once_per_drain_and_off_the_audio_callback() {
    let rig = speaker_rig(1);
    let stream = rig.sound.stream(0);
    let place = Arc::new(Mutex::new(None));
    let seen = place.clone();
    rig.speaker.on_drained(Arc::new(move || {
        *seen.lock() = Some(std::thread::current().id());
    }));
    stream.pull(2);
    assert_eq!(rig.drained(), 0); // silence is not a drain
    rig.speaker.play(&[1330; 4]);
    stream.pull(2);
    assert_eq!((rig.drained(), rig.speaker.idle_since()), (0, None));
    assert!(near(rig.core.meter.out().into(), 0.5));
    rig.time.advance(1.0);
    stream.pull(4);
    assert_eq!((rig.drained(), rig.speaker.idle_since()), (1, Some(1001.0)));
    assert!(place.lock().is_some_and(|id| id != std::thread::current().id()));
    stream.pull(4);
    stream.pull(4);
    assert_eq!((rig.drained(), rig.core.meter.out()), (1, 0.0));
    rig.speaker.flush(); // nothing was playing
    rig.speaker.play(&[500; 4]);
    stream.pull(8);
    assert_eq!(rig.drained(), 2);
}

#[test]
fn flush_empties_and_counts_as_one_drain() {
    let rig = speaker_rig(1);
    rig.speaker.play(&[1, 2]);
    rig.speaker.flush();
    assert_eq!((rig.sound.stream(0).pull(2), rig.speaker.idle_since()), (vec![0, 0], Some(1000.0)));
    rig.speaker.flush();
    assert_eq!(rig.drained(), 1);
}

#[test]
fn pending_counts_the_ring_and_the_device() {
    let rig = speaker_rig(3600);
    assert_eq!(rig.speaker.pending_s(), 0.0);
    rig.speaker.play(&[0; 12_000]);
    assert!(near(rig.speaker.pending_s(), 0.5 + 0.20)); // the device has not said yet
    rig.sound.stream(0).pull(2_400);
    assert!(near(rig.speaker.pending_s(), 0.4 + 0.05));
    rig.sound.stream(0).pull(9_600);
    assert!(near(rig.speaker.pending_s(), 0.05));
    rig.time.advance(0.03);
    assert!(near(rig.speaker.pending_s(), 0.02));
    rig.time.advance(1.0);
    assert_eq!(rig.speaker.pending_s(), 0.0);
}

#[test]
fn converts_and_spreads_to_the_device_and_flushes_at_once() {
    let rig = rig_with(48_000, 2, |_| {});
    rig.speaker.open();
    rig.engine.settle();
    let stream = rig.sound.stream(0);
    let tone: Vec<i16> = sine(440.0, 24_000, 24_000, 0.5).iter().map(|x| (x * 32767.0) as i16).collect();
    rig.speaker.play(&tone);
    let out: Vec<f32> = (0..52).flat_map(|_| stream.pull_f32(1024 * 2)).collect(); // 1.1 s
    assert!(out.chunks(2).all(|f| f[0] == f[1]));
    let energy: f32 = out.chunks(2).map(|f| f[0] * f[0]).sum();
    assert!((energy / (0.125 * 48_000.0) - 1.0).abs() < 0.02, "{energy}"); // all of it came out
    assert!(out[out.len() - 2_000..].iter().all(|&x| x == 0.0));
    assert_eq!(rig.drained(), 1);

    rig.speaker.play(&tone);
    assert!(rms(&stream.pull_f32(9_000)) > 0.1);
    rig.speaker.flush();
    assert!(stream.pull_f32(4_096).iter().all(|&x| x == 0.0));
}

#[test]
fn taps_hear_what_is_played() {
    let rig = speaker_rig(1);
    let heard = Arc::new(Mutex::new(Vec::<i16>::new()));
    let log = heard.clone();
    let _bad = rig.speaker.add_tap(Arc::new(|_| panic!("a bad listener")));
    let tap = rig.speaker.add_tap(Arc::new(move |pcm| log.lock().extend(pcm)));
    rig.speaker.play(&[1, 2]);
    drop(tap);
    rig.speaker.play(&[3]);
    assert_eq!(*heard.lock(), [1, 2]);
}

#[test]
fn without_a_device_every_play_is_a_drain() {
    let rig = rig_with(24_000, 1, |_| {});
    rig.speaker.play(&[0; 50]); // never opened
    assert_eq!(rig.drained(), 1);
    rig.set("output_device", "Headphones");
    *rig.sound.broken.lock() = vec!["Headphones", ""];
    rig.speaker.open();
    rig.engine.settle();
    let (_, output, ok, detail) = rig.status();
    assert_eq!((output.as_str(), ok, detail.contains("-9986")), ("Headphones", false, true));
    rig.speaker.play(&[0; 50]);
    rig.speaker.play(&[0; 50]);
    assert_eq!((rig.drained(), rig.speaker.pending_s()), (3, 0.0));
    assert!(rig.speaker.idle_since().is_some());
    *rig.sound.broken.lock() = vec!["Headphones"];
    rig.speaker.reopen();
    rig.engine.settle();
    assert_eq!(rig.status(), (String::new(), "Built-in Out".into(), true, String::new()));
    rig.speaker.close();
    rig.engine.settle();
    assert!(!rig.sound.stream(0).running());
}

#[test]
fn an_unplugged_speaker_plays_on_through_the_default_device() {
    let rig = rig_with(24_000, 1, |t| t.out_prebuffer_samples = 1);
    rig.set("output_device", "Headphones");
    rig.speaker.open();
    rig.engine.settle();
    let dead = rig.sound.stream(0);
    assert_eq!(dead.device.as_deref(), Some("Headphones"));
    rig.speaker.play(&[1, 2]);
    rig.sound.outputs.lock().retain(|n| n != "Headphones");
    dead.trouble(Trouble::Lost("the device went away".into()));
    rig.engine.settle();
    dead.trouble(Trouble::Lost("again".into())); // late news of a dead stream
    rig.pass(0.5);
    assert_eq!((rig.sound.opened(), dead.running()), (2, false));
    assert_eq!(rig.status(), (String::new(), "Built-in Out".into(), true, String::new()));
    assert_eq!((rig.sound.stream(1).pull(2), rig.drained()), (vec![1, 2], 1));
}

#[test]
fn a_speaker_that_keeps_dying_drains_reports_and_recovers() {
    let rig = speaker_rig(1);
    rig.speaker.play(&[1; 50]);
    for i in 0..4 {
        rig.sound.stream(i).trouble(Trouble::Lost("the device went away".into()));
        rig.engine.settle();
        if i < 3 {
            rig.pass(0.5);
        }
    }
    assert_eq!((rig.sound.opened(), rig.drained()), (4, 1)); // what was playing will never end by itself
    let (_, _, ok, detail) = rig.status();
    assert_eq!((ok, detail.as_str()), (false, "Audio output stopped: the device went away"));
    rig.speaker.play(&[1; 50]);
    assert_eq!((rig.drained(), rig.speaker.pending_s()), (2, 0.0));
    rig.pass(5.0);
    rig.speaker.play(&[1]);
    assert_eq!((rig.status().2, rig.speaker.idle_since()), (true, None));
}

#[test]
fn a_rerouted_speaker_keeps_playing_under_its_new_name() {
    let rig = speaker_rig(1);
    rig.speaker.play(&[1, 2]);
    rig.sound.outputs.lock().insert(0, "AirPods".into());
    rig.sound.stream(0).trouble(Trouble::Rerouted);
    rig.engine.settle();
    assert_eq!((rig.speaker.device_name(), rig.status().2), ("AirPods".into(), true));
    assert_eq!((rig.sound.opened(), rig.sound.stream(0).pull(2)), (1, vec![1, 2]));
}

#[test]
fn audio_played_while_the_device_starts_is_kept() {
    let rig = rig_with(24_000, 1, |t| t.out_prebuffer_samples = 1);
    rig.speaker.open();
    rig.speaker.play(&[5, 6]);
    rig.engine.settle();
    assert_eq!((rig.sound.stream(0).pull(2), rig.drained()), (vec![5, 6], 1));
}

// ---- install ----
#[test]
fn install_fills_the_slots_and_starts_nothing() {
    let mut bed = TestBed::new();
    let lifecycles = bed.install(alfred_core::testkit::rt(), crate::install).unwrap();
    assert_eq!(lifecycles.iter().map(|l| l.name()).collect::<Vec<_>>(), ["ducker"]);
    let s = &bed.services;
    assert!(s.devices.get().is_some() && s.ducker.get().is_some());
    assert!(!s.audio_in.need().unwrap().is_open());
    assert_eq!(s.audio_out.need().unwrap().pending_s(), 0.0);
    assert!(bed.seen(EventKind::AudioStatus).is_empty());
}
