//! Sound through the real pipeline: device blocks, resampling, levels, the gate, the session, the
//! fake link. The room is simulated: noise, the user, and his own voice coming back.
use std::any::Any;
use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::sync::Arc;
use std::time::Duration;

use alfred_audio::{Backend, Format, MakePump, Pump, TroubleFn};
use alfred_core::audio::DeviceKind;
use alfred_core::link::{ClientMsg, ServerEvent as Ev};
use alfred_core::services::SessionApi;
use alfred_core::{Res, State, Tunables};
use parking_lot::Mutex;

use crate::rig::Rig;

const RATE: u32 = 48_000;
/// 32 ms.
const STEP: usize = 1536;
const PER_S: usize = RATE as usize / STEP + 1;

/// How his voice comes back into the microphone, and the noise there (int16 RMS).
#[derive(Clone, Copy, Default)]
struct Room {
    delay_ms: usize,
    gain: f32,
    noise: f32,
}
#[derive(Default)]
struct Sound {
    pumps: [Option<Pump>; 2],
    /// Samples the user will say.
    user: VecDeque<f32>,
    echo: VecDeque<f32>,
    noise: u32,
    playing: bool,
}
struct RoomBackend(Room, Mutex<Sound>);
impl Backend for RoomBackend {
    fn names(&self, _: DeviceKind) -> Res<Vec<String>> {
        Ok(vec!["room".into()])
    }
    fn default_name(&self, _: DeviceKind) -> Option<String> {
        Some("room".into())
    }
    fn open(&self, kind: DeviceKind, _: Option<&str>, make: MakePump, _: TroubleFn) -> Res<Box<dyn Any>> {
        let pump = make(Format { rate: RATE, channels: 1 })?;
        self.1.lock().pumps[kind as usize] = Some(pump);
        Ok(Box::new(()))
    }
}
impl RoomBackend {
    /// One device block each way. True when the speaker has just run dry.
    fn tick(&self) -> bool {
        let mut s = self.1.lock();
        let s = &mut *s;
        let mut out = vec![0f32; STEP];
        if let Some(Pump::Out(f)) = &mut s.pumps[DeviceKind::Output as usize] {
            f(&mut out, 0.05);
        }
        if s.echo.is_empty() {
            s.echo.resize(self.0.delay_ms * RATE as usize / 1000, 0.0);
        }
        s.echo.extend(&out);
        let mut heard: Vec<f32> = s.echo.drain(..STEP).map(|x| x * self.0.gain).collect();
        for x in &mut heard {
            s.noise = s.noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (s.noise >> 8) as f32 / (1 << 23) as f32 - 1.0; // -1..1, RMS 0.577
            *x += noise * self.0.noise / 0.577 / 32768.0 + s.user.pop_front().unwrap_or(0.0);
        }
        if let Some(Pump::In(f)) = &mut s.pumps[DeviceKind::Input as usize] {
            f(&heard);
        }
        let playing = out.iter().any(|x| *x != 0.0);
        std::mem::replace(&mut s.playing, playing) && !playing
    }
}

/// A buzz with harmonics in syllables of changing loudness, with a pause every 1.5 s.
fn voice(secs: f32, rate: u32, pitch: f32, amp: f32) -> Vec<f32> {
    let one = |i: usize| {
        let t = i as f32 / rate as f32;
        let buzz: f32 = (1..8).map(|h| (TAU * pitch * h as f32 * t).sin() / h as f32).sum();
        let syllable = (TAU * 2.0 * t).sin().abs().sqrt() * (0.6 + 0.4 * (TAU * 0.37 * t).sin());
        if t % 1.5 > 1.3 { 0.0 } else { buzz * syllable * amp }
    };
    (0..(secs * rate as f32) as usize).map(one).collect()
}
fn reply(secs: f32) -> Vec<Ev> {
    let pcm: Vec<i16> = voice(secs, 24_000, 110.0, 0.2).iter().map(|x| (x * 32767.0) as i16).collect();
    pcm.chunks(2400).map(|c| Ev::Audio(c.to_vec())).collect()
}

struct Scene {
    r: Rig,
    room: Arc<RoomBackend>,
}
impl Scene {
    async fn new(room: Room, interrupt: bool) -> Self {
        let room = Arc::new(RoomBackend(room, Mutex::default()));
        let t = Tunables { keepalive_s: 1e6, ..Tunables::default() };
        let setup = Rig::new().tunables(t).config("voice_interrupt", interrupt.into());
        let r = setup.sound(room.clone()).start().await;
        for _ in 0..2000 {
            if room.1.lock().pumps.iter().all(Option::is_some) {
                return Self { r, room };
            }
            std::thread::sleep(Duration::from_millis(1)); // the engine opens them on its own thread
        }
        panic!("the devices do not open");
    }
    fn say(&self, secs: f32) {
        self.room.1.lock().user.extend(voice(secs, RATE, 190.0, 0.12));
    }
    async fn step(&self, blocks: usize) {
        for _ in 0..blocks {
            tokio::time::sleep(Duration::from_millis(32)).await;
            if self.room.tick() {
                std::thread::sleep(Duration::from_millis(5)); // the engine thread reports the drain
            }
            for _ in 0..12 {
                tokio::task::yield_now().await;
            }
        }
    }
    fn heard(&self) -> usize {
        self.r.audio()
    }
    fn ends(&self) -> usize {
        self.r.sent().iter().filter(|m| **m == ClientMsg::AudioEnd).count()
    }
    fn listened(&self) -> bool {
        self.r.states().contains(&State::Listening)
    }
}

/// Level 0.034 to 0.074 is what a quiet room measures on the user's Mac.
const QUIET: Room = Room { delay_ms: 0, gain: 0.0, noise: 200.0 };

#[tokio::test(start_paused = true)]
async fn a_minute_of_room_noise_is_never_speech() {
    let s = Scene::new(QUIET, false).await;
    s.step(60 * PER_S).await;
    assert_eq!((s.heard(), s.ends(), s.listened()), (0, 0, false));
    s.r.finish();
}

#[tokio::test(start_paused = true)]
async fn speech_in_that_noise_is_one_turn_with_its_beginning() {
    let s = Scene::new(QUIET, false).await;
    s.step(5 * PER_S).await;
    s.say(3.0);
    s.step(3 * PER_S).await;
    assert!(s.listened());
    s.step(2 * PER_S).await;
    assert_eq!(s.ends(), 1);
    // 3 s of speech, the hangover, and the preroll before it
    let blocks = s.heard();
    assert!((94 + 30..94 + 60).contains(&blocks), "{blocks}");
    let first: Vec<i16> = s.r.sent().iter().take(12).fold(vec![], |mut all, m| {
        if let ClientMsg::Audio(pcm) = m {
            all.extend(pcm);
        }
        all
    });
    let quiet = first[..512].iter().map(|x| f32::from(*x).powi(2)).sum::<f32>() / 512.0;
    assert!(quiet.sqrt() < 400.0, "it starts in the silence before the first word");
    s.r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_question_across_the_start_of_a_reply_arrives_whole() {
    let s = Scene::new(QUIET, false).await;
    s.step(5 * PER_S).await;
    s.say(1.2);
    s.step(PER_S / 2).await;
    s.r.link.state().allow_barge_in = true;
    s.r.push(reply(0.5)).await;
    let before = s.heard();
    s.step(PER_S / 2).await;
    assert!(s.heard() >= before + PER_S / 2 - 1, "{before} {}", s.heard());
    assert!(!s.r.states().contains(&State::Speaking));
    s.r.finish();
}

#[tokio::test(start_paused = true)]
async fn his_own_voice_never_interrupts_him_and_is_never_sent() {
    for (gain, delay_ms) in [(0.1, 50), (0.1, 300), (0.3, 150), (0.6, 50), (0.6, 300)] {
        let s = Scene::new(Room { delay_ms, gain, noise: 150.0 }, true).await;
        s.step(2 * PER_S).await;
        for _ in 0..3 {
            s.r.push(reply(20.0).into_iter().chain([Ev::TurnDone])).await;
            s.step(22 * PER_S).await;
            assert_ne!(s.r.session.state(), State::Speaking);
        }
        assert_eq!((s.heard(), s.listened()), (0, false), "gain {gain} delay {delay_ms}");
        s.r.finish();
    }
}

#[tokio::test(start_paused = true)]
async fn the_user_talking_over_him_is_heard_from_the_first_word() {
    for (gain, delay_ms) in [(0.0, 0), (0.1, 50), (0.1, 150)] {
        let s = Scene::new(Room { delay_ms, gain, noise: 150.0 }, true).await;
        s.step(2 * PER_S).await;
        s.r.push(reply(20.0)).await;
        s.step(4 * PER_S).await;
        assert_eq!(s.r.session.state(), State::Speaking);
        s.r.link.state().allow_barge_in = true;
        s.say(2.0);
        s.step(PER_S * 6 / 10).await;
        assert_ne!(s.r.session.state(), State::Speaking, "gain {gain} delay {delay_ms}");
        s.step(PER_S / 5).await;
        assert!(s.heard() >= PER_S * 6 / 10, "{}", s.heard());
        s.r.finish();
    }
}
