//! Hears the user talk over Alfred. Pure. It works on int16 RMS, because the 0..1 levels are cut off
//! at 1 and then say nothing about how much of his voice comes back into the microphone.
use std::collections::VecDeque;

/// Blocks (32 ms) at the start of a reply that only teach the echo.
const LEARN: u32 = 16;
/// His voice reaches the microphone this many blocks late at most.
const LATE: usize = 12;
/// This many of the last WINDOW blocks must be louder than his echo can be.
const HITS: usize = 8;
const WINDOW: usize = 10;
/// Below this he is as good as silent, and a ratio means nothing.
const AUDIBLE: f32 = 300.0;
const LEAST: f32 = 440.0;
const MARGIN: f32 = 2.5;
const NOISE: f32 = 1.5;
const LEARN_RATE: f32 = 0.1;

#[derive(Default)]
pub struct Barge {
    outs: VecDeque<f32>,
    hits: VecDeque<bool>,
    learned: u32,
    /// The largest share of his voice that came back.
    echo: f32,
}
impl Barge {
    /// `out`: what leaves the speaker now. True once the user is clearly talking over him.
    pub fn next(&mut self, mic: f32, out: f32, floor: f32) -> bool {
        self.outs.push_back(out);
        if self.outs.len() > LATE {
            self.outs.pop_front();
        }
        let played = self.outs.iter().copied().fold(0.0, f32::max);
        // Without the room's own noise, which would count as echo in the quiet parts of his voice.
        let share = (mic - floor * NOISE).max(0.0) / played.max(1.0);
        if self.learned < LEARN {
            if played >= AUDIBLE {
                self.learned += 1;
                self.echo = self.echo.max(share);
            }
            return false;
        }
        let hit = mic > LEAST.max(floor * 3.0).max(self.echo * played * MARGIN);
        if !hit && played >= AUDIBLE {
            // Slowly: the soft start of the user's own words is in here too.
            self.echo += (share - self.echo).max(0.0) * LEARN_RATE;
        }
        self.hits.push_back(hit);
        if self.hits.len() > WINDOW {
            self.hits.pop_front();
        }
        self.hits.iter().filter(|h| **h).count() >= HITS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// His voice: syllables of changing loudness.
    fn voice(i: usize) -> f32 {
        1500.0 + 3500.0 * ((i as f32 * 0.7).sin() * (i as f32 * 0.13).cos()).abs()
    }
    fn run(gain: f32, late: usize, user: impl Fn(usize) -> f32) -> Option<usize> {
        let mut b = Barge::default();
        (0..2000).find(|&i| {
            let echo = if i >= late { voice(i - late) * gain } else { 0.0 };
            b.next(echo.hypot(user(i)).hypot(150.0), voice(i), 150.0)
        })
    }

    #[test]
    fn his_own_echo_never_counts_as_the_user() {
        for gain in [0.0, 0.1, 0.3, 0.6] {
            for late in [2, 5, 9] {
                assert_eq!(run(gain, late, |_| 0.0), None, "gain {gain} late {late}");
            }
        }
    }

    #[test]
    fn the_user_is_heard_within_half_a_second_and_a_cough_is_not() {
        let talk = |from: usize, to: usize| move |i| if (from..to).contains(&i) { 2500.0 } else { 0.0 };
        for gain in [0.0, 0.1] {
            let at = run(gain, 5, talk(100, 400));
            assert!(at.is_some_and(|at| (100..116).contains(&at)), "gain {gain}: {at:?}");
            assert_eq!(run(gain, 5, talk(100, 105)), None);
        }
    }
}
