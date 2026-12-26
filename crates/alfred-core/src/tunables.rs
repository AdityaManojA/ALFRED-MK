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
    pub reply_hold_s: f64,
    pub echo_tail_s: f64,
    pub out_latency_s: f64,
    pub out_prebuffer_samples: usize,
    pub out_queue_s: f64,
    // session
    pub keepalive_s: f64,
    pub stale_turn_s: f64,
    pub user_quiet_s: f64,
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
    pub confirm_timeout_s: f64,
    pub result_cap_chars: usize,
    // wake word
    pub wake_threshold: f32,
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
            reply_hold_s: 0.5,
            echo_tail_s: 0.25,
            out_latency_s: 0.08,
            out_prebuffer_samples: 3_600,
            out_queue_s: 30.0,
            keepalive_s: 20.0,
            stale_turn_s: 20.0,
            user_quiet_s: 0.25,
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
            confirm_timeout_s: 90.0,
            result_cap_chars: 4_000,
            wake_threshold: 0.038,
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
            &mut t.confirm_timeout_s,
            &mut t.wake_cooldown_s,
            &mut t.checkin_silence_s,
            &mut t.checkin_cooldown_s,
            &mut t.alert_cooldown_s,
        ] {
            *v /= 100.0;
        }
        t.backoff_jitter = 0.0;
        t
    }
}
