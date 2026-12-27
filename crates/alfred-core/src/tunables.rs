//! Every timing constant, in one place.
#[derive(Debug, Clone, PartialEq)]
pub struct Tunables {
    // audio
    pub mic_rate: u32,
    pub mic_block: usize,
    pub out_rate: u32,
    pub speech_level: f32,
    pub hangover_s: f64,
    pub preroll_chunks: usize,
    pub mic_backlog: usize,
    /// While the link is coming up: about 10 s, so that no words are lost.
    pub mic_backlog_connecting: usize,
    /// Sound louder than this always counts as speech, whatever the room is like.
    pub open_level_max: f32,
    /// This many of the last 5 blocks must be loud: a click is no speech.
    pub onset_blocks: usize,
    /// Kept while asleep, so that the words after the wake word are sent too.
    pub wake_preroll_blocks: usize,
    pub reply_hold_s: f64,
    pub echo_tail_s: f64,
    pub out_latency_s: f64,
    pub out_prebuffer_samples: usize,
    pub out_queue_s: f64,
    // session
    pub keepalive_s: f64,
    pub stale_turn_s: f64,
    pub user_quiet_s: f64,
    /// A sound without words ends the user's turn after this long; a loud one after the second.
    pub no_words_s: f64,
    pub no_words_loud_s: f64,
    /// So does a sound that goes on this long after its last words, or four times this long in all.
    pub utterance_cap_s: f64,
    /// A reply that starts this soon after the user's last word is held for up to the second.
    pub overlap_s: f64,
    pub reply_held_s: f64,
    /// A cut-in that brings no words within this long was his own echo.
    pub barge_words_s: f64,
    pub prompt_turn_cap_s: f64,
    pub auto_sleep_s: f64,
    pub wake_holdoff_s: f64,
    pub goodbye_start_s: f64,
    pub goodbye_finish_s: f64,
    pub asleep_close_s: f64,
    pub connect_timeout_s: f64,
    // reconnect
    pub backoff_base_s: f64,
    pub backoff_cap_s: f64,
    pub backoff_jitter: f64,
    pub lived_reset_s: f64,
    pub storm_connects: usize,
    pub storm_window_s: f64,
    pub storm_hold_s: f64,
    pub storm_hold_cap_s: f64,
    pub policy_delay_s: f64,
    // tools
    pub calls_per_epoch: u32,
    pub suppressed_before_reset: u32,
    pub tool_timeout_s: f64,
    /// A tool that may take longer than tool_timeout_s is acknowledged after this, so the mic opens.
    pub long_ack_s: f64,
    pub confirm_timeout_s: f64,
    pub result_cap_chars: usize,
    // wake word
    pub wake_threshold: f32,
    /// For the layer trained on the user's own recordings.
    pub wake_head_threshold: f32,
    pub wake_frames: u32,
    pub wake_rms_min: f32,
    pub wake_cooldown_s: f64,
    // proactive
    pub checkin_silence_s: f64,
    pub checkin_cooldown_s: f64,
    pub alert_cooldown_s: f64,
}
impl Default for Tunables {
    fn default() -> Self {
        Self {
            mic_rate: 16_000,
            mic_block: 512,
            out_rate: 24_000,
            speech_level: 0.03,
            hangover_s: 1.2,
            preroll_chunks: 16,
            mic_backlog: 40,
            mic_backlog_connecting: 310,
            open_level_max: 0.25,
            onset_blocks: 3,
            wake_preroll_blocks: 48,
            reply_hold_s: 0.5,
            echo_tail_s: 0.25,
            out_latency_s: 0.08,
            out_prebuffer_samples: 3_600,
            out_queue_s: 30.0,
            keepalive_s: 20.0,
            stale_turn_s: 20.0,
            user_quiet_s: 0.25,
            no_words_s: 6.0,
            no_words_loud_s: 30.0,
            utterance_cap_s: 30.0,
            overlap_s: 0.35,
            reply_held_s: 0.6,
            barge_words_s: 3.0,
            prompt_turn_cap_s: 120.0,
            auto_sleep_s: 15.0,
            wake_holdoff_s: 3.0,
            goodbye_start_s: 3.0,
            goodbye_finish_s: 8.0,
            asleep_close_s: 600.0,
            connect_timeout_s: 20.0,
            backoff_base_s: 0.5,
            backoff_cap_s: 30.0,
            backoff_jitter: 0.2,
            lived_reset_s: 30.0,
            storm_connects: 6,
            storm_window_s: 60.0,
            storm_hold_s: 60.0,
            storm_hold_cap_s: 300.0,
            policy_delay_s: 60.0,
            calls_per_epoch: 12,
            suppressed_before_reset: 3,
            tool_timeout_s: 30.0,
            long_ack_s: 4.0,
            confirm_timeout_s: 90.0,
            result_cap_chars: 4_000,
            wake_threshold: 0.038,
            wake_head_threshold: 0.9,
            wake_frames: 2,
            wake_rms_min: 50.0,
            wake_cooldown_s: 1.2,
            checkin_silence_s: 900.0,
            checkin_cooldown_s: 1_200.0,
            alert_cooldown_s: 300.0,
        }
    }
}
impl Tunables {
    /// Short timings for the few tests that must use real time.
    pub fn fast() -> Self {
        let mut t = Self::default();
        for v in [
            &mut t.hangover_s,
            &mut t.reply_hold_s,
            &mut t.echo_tail_s,
            &mut t.keepalive_s,
            &mut t.stale_turn_s,
            &mut t.user_quiet_s,
            &mut t.no_words_s,
            &mut t.no_words_loud_s,
            &mut t.utterance_cap_s,
            &mut t.reply_held_s,
            &mut t.barge_words_s,
            &mut t.prompt_turn_cap_s,
            &mut t.auto_sleep_s,
            &mut t.wake_holdoff_s,
            &mut t.goodbye_start_s,
            &mut t.goodbye_finish_s,
            &mut t.asleep_close_s,
            &mut t.connect_timeout_s,
            &mut t.backoff_base_s,
            &mut t.backoff_cap_s,
            &mut t.lived_reset_s,
            &mut t.storm_window_s,
            &mut t.storm_hold_s,
            &mut t.storm_hold_cap_s,
            &mut t.policy_delay_s,
            &mut t.tool_timeout_s,
            &mut t.long_ack_s,
            &mut t.confirm_timeout_s,
            &mut t.wake_cooldown_s,
            &mut t.checkin_silence_s,
            &mut t.checkin_cooldown_s,
            &mut t.alert_cooldown_s,
        ] {
            *v /= 100.0;
        }
        t.backoff_jitter = 0.0;
        t.onset_blocks = 1; // these tests feed single blocks
        t.overlap_s = 0.0; // and answer them at once
        t
    }
}
