//! Quiet sound effects, made here from sine waves. Off until the user turns them on in Settings, and
//! silent while Alfred is muted.
use std::f32::consts::TAU;
use std::sync::Arc;

use alfred_core::bus::Level;
use alfred_core::{Core, Event, EventKind, State};
use parking_lot::Mutex;

use crate::speaker::Speaker;

const NOTE_S: f32 = 0.07;
/// Of full scale: well below the voice.
const LOUDEST: f32 = 0.08;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Sound {
    /// He woke up and listens.
    Listens,
    /// A Yes/No question is on the screen.
    Asks,
    /// What the user said Yes to has worked.
    Done,
    Failed,
}

/// One or two short notes that fade out.
fn samples(sound: Sound, rate: u32) -> Vec<f32> {
    let notes: &[f32] = match sound {
        Sound::Listens => &[587.0, 784.0],
        Sound::Asks => &[698.0],
        Sound::Done => &[784.0, 988.0],
        Sound::Failed => &[330.0, 262.0],
    };
    let rate = rate as f32;
    let len = (NOTE_S * rate) as usize;
    let note = |hz: &f32| {
        let hz = *hz;
        (0..len).map(move |i| {
            let (t, left) = (i as f32 / rate, 1.0 - i as f32 / len as f32);
            // 4 ms in, then down to nothing: no click at either end
            LOUDEST * (t / 0.004).min(1.0) * left * left * (TAU * hz * t).sin()
        })
    };
    notes.iter().flat_map(note).collect()
}

/// What was last heard about him, as far as sounds care.
#[derive(Default)]
struct Now {
    asleep: bool,
    muted: bool,
}
impl Now {
    fn sound(&mut self, event: &Event) -> Option<Sound> {
        let sound = match event {
            Event::StateChanged { state } => {
                let woke = self.asleep && matches!(state, State::Idle | State::Listening);
                self.asleep = match state {
                    State::Sleeping => true,
                    State::Offline | State::Initialising => self.asleep, // the link closes in a long sleep
                    _ => false,
                };
                woke.then_some(Sound::Listens)
            }
            Event::MicMuted { muted } | Event::SetMuted { muted } => {
                self.muted = *muted;
                None
            }
            Event::ConfirmRequested { .. } => Some(Sound::Asks),
            Event::ConfirmDone { ok, .. } => Some(if *ok { Sound::Done } else { Sound::Failed }),
            Event::Toast { level: Level::Error, .. } => Some(Sound::Failed),
            _ => None,
        };
        sound.filter(|_| !self.muted)
    }
}

pub(crate) fn listen(core: &Arc<Core>, speaker: Arc<Speaker>) {
    let kinds = [
        EventKind::StateChanged,
        EventKind::MicMuted,
        EventKind::SetMuted,
        EventKind::ConfirmRequested,
        EventKind::ConfirmDone,
        EventKind::Toast,
    ];
    let (now, config, rate) = (Mutex::new(Now::default()), core.config.clone(), core.tunables.out_rate);
    let hear = move |event: &Event| {
        let sound = now.lock().sound(event);
        if let Some(sound) = sound.filter(|_| config.flag("sound_effects")) {
            speaker.tick(samples(sound, rate));
        }
    };
    core.bus.subscribe(&kinds, Arc::new(hear)).forever();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sound_is_short_soft_and_ends_in_silence() {
        for sound in [Sound::Listens, Sound::Asks, Sound::Done, Sound::Failed] {
            let s = samples(sound, 24_000);
            let peak = s.iter().fold(0f32, |m, x| m.max(x.abs()));
            assert!(s.len() <= 24_000 / 5 && (0.02..=LOUDEST).contains(&peak), "{sound:?} {peak}");
            assert!(s[0].abs() < 0.001 && s[s.len() - 1].abs() < 0.001, "{sound:?} clicks");
        }
    }

    #[test]
    fn events_become_sounds_unless_muted() {
        let state = |state| Event::StateChanged { state };
        let mut now = Now::default();
        assert_eq!(now.sound(&state(State::Idle)), None, "not at the start");
        now.sound(&state(State::Sleeping));
        assert_eq!(now.sound(&state(State::Listening)), Some(Sound::Listens));
        assert_eq!(now.sound(&state(State::Idle)), None);
        // after ten minutes the link was closed: he connects before he listens
        for quiet in [State::Sleeping, State::Offline, State::Initialising] {
            assert_eq!(now.sound(&state(quiet)), None);
        }
        assert_eq!(now.sound(&state(State::Idle)), Some(Sound::Listens));
        let done = |ok| Event::ConfirmDone { key: "k".into(), ok };
        assert_eq!(now.sound(&done(true)), Some(Sound::Done));
        assert_eq!(now.sound(&done(false)), Some(Sound::Failed));
        let failed = Event::Toast { text: "x".into(), level: Level::Error };
        assert_eq!(now.sound(&failed), Some(Sound::Failed));
        now.sound(&Event::SetMuted { muted: true });
        assert_eq!(now.sound(&failed), None);
    }
}
