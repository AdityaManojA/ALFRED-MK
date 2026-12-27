use super::SendKind::{AppPrompt as APP, MicAudio as MIC};
use super::*;

fn t() -> Tunables {
    Tunables::default()
}
fn online(wake_enabled: bool) -> TurnState {
    let mut s = TurnState::new(t(), wake_enabled);
    s.on_connecting(0.0);
    s.on_connected(0.0);
    s.wake(0.0);
    s
}
fn near(a: Option<f64>, b: f64) -> bool {
    a.is_some_and(|a| (a - b).abs() < 1e-9)
}

#[test]
fn gate_verdict_order() {
    let base = GateView {
        muted: false,
        awake: true,
        wake_enabled: true,
        watch: false,
        cut: false,
        model_turn: false,
        echo_until: 0.0,
        hold_until: 0.0,
    };
    let v = |g: GateView| g.verdict(10.0);
    assert_eq!(v(base), Verdict::Send);
    // 1 muted beats everything
    assert_eq!(v(GateView { muted: true, awake: false, ..base }), Verdict::Drop);
    // 2 asleep beats the model turn and the echo
    assert_eq!(v(GateView { awake: false, model_turn: true, echo_until: 99.0, ..base }), Verdict::Wake);
    assert_eq!(v(GateView { awake: false, wake_enabled: false, ..base }), Verdict::Drop);
    // 3 model speaking or echo tail
    assert_eq!(v(GateView { model_turn: true, ..base }), Verdict::Drop);
    assert_eq!(v(GateView { echo_until: 10.1, ..base }), Verdict::Drop);
    assert_eq!(v(GateView { echo_until: 10.0, ..base }), Verdict::Send);
    // 4 a reply is coming
    assert_eq!(v(GateView { hold_until: 10.1, ..base }), Verdict::Drop);
}

#[test]
fn the_epoch_comes_only_from_real_user_input() {
    let mut s = online(false);
    s.on_user_speech(1.0);
    assert_eq!(s.epoch, 0);
    s.on_user_transcript(1.1);
    s.on_user_transcript(1.2); // later fragments of the same turn
    assert_eq!(s.epoch, 1);
    s.on_model_audio(2.0);
    s.on_user_transcript(2.1); // a late fragment while the model answers
    s.on_tool_calls(2, 3.0);
    s.on_tool_done(4.0);
    s.on_tool_done(4.0);
    s.on_model_text(5.0);
    s.on_turn_done(6.0);
    s.on_drained(7.0, 0.08);
    s.on_prompt_sent(9.0, false);
    s.on_model_audio(10.0);
    s.on_interrupted(11.0);
    s.on_disconnected(12.0);
    s.on_connecting(13.0);
    s.on_connected(13.0);
    s.on_deadline(500.0);
    assert_eq!(s.epoch, 1);
    s.on_user_transcript(601.0);
    assert_eq!(s.epoch, 2);
    s.on_user_text(602.0);
    assert_eq!(s.epoch, 3);
}

#[test]
fn the_ui_state_is_derived() {
    let mut s = TurnState::new(t(), true);
    let mut seen = vec![s.ui_state()];
    let mut step = |s: &mut TurnState, f: &dyn Fn(&mut TurnState)| {
        f(s);
        seen.push(s.ui_state());
    };
    step(&mut s, &|s| s.on_connecting(0.0));
    step(&mut s, &|s| s.on_connected(0.0));
    step(&mut s, &|s| assert!(s.wake(0.0)));
    step(&mut s, &|s| s.on_user_speech(1.0));
    step(&mut s, &|s| s.on_model_text(2.0));
    step(&mut s, &|s| s.on_model_audio(2.0));
    step(&mut s, &|s| s.on_tool_calls(1, 3.0));
    step(&mut s, &|s| s.set_muted(true));
    use State::*;
    assert_eq!(seen, [Offline, Initialising, Sleeping, Idle, Listening, Thinking, Speaking, Thinking, Muted]);
    assert!(!s.want_mic_open());
    s.set_muted(false);
    assert!(s.want_mic_open());
    s.set_wake_enabled(false);
    s.sleep();
    assert!(!s.want_mic_open()); // asleep with the wake word off: the stream is closed
}

#[test]
fn blocks_captured_before_a_mute_do_not_start_a_turn() {
    let mut s = online(false);
    s.set_muted(true);
    s.on_user_speech(1.0);
    assert_eq!(s.turn, Turn::Quiet);
}

#[test]
fn turn_transitions() {
    let mut s = online(false);
    s.on_user_speech(1.0);
    assert_eq!(s.turn, Turn::User);
    s.on_model_audio(2.0);
    assert_eq!(s.turn, Turn::Model);
    s.on_tool_calls(2, 3.0);
    s.on_tool_done(4.0);
    assert_eq!(s.turn, Turn::Tool); // one call is still open
    s.on_tool_done(5.0);
    assert_eq!(s.turn, Turn::Model);
    s.on_turn_done(6.0);
    assert!(s.model_turn()); // the speaker still plays
    s.on_drained(7.0, 0.08);
    assert_eq!(s.turn, Turn::Quiet);
    // Interrupted or TurnDone that arrive after typed text do not end the user's turn
    s.on_model_audio(8.0);
    s.on_user_text(9.0);
    s.on_interrupted(9.1);
    s.on_turn_done(9.2);
    assert_eq!(s.turn, Turn::User);
    let epoch = s.epoch;
    s.on_disconnected(10.0);
    assert_eq!((s.turn, s.awake(), s.epoch, s.ui_state()), (Turn::Quiet, true, epoch, State::Offline));
}

#[test]
fn an_app_prompt_waits_for_the_foreground_to_be_idle() {
    let mut s = online(false);
    assert!(s.may_send(APP, 1.0));
    s.on_user_speech(1.0);
    assert!(!s.may_send(APP, 1.1));
    s.on_user_speech_end(1.2);
    assert!(!s.may_send(APP, 5.0)); // still the user's turn: a reply is coming
    s.on_model_text(5.0);
    assert!(!s.may_send(APP, 5.1));
    s.on_model_audio(5.2);
    s.on_tool_calls(1, 6.0);
    assert!(!s.may_send(APP, 6.1));
    s.on_tool_done(7.0);
    assert!(!s.may_send(APP, 7.1));
    s.on_turn_done(8.0);
    assert!(!s.may_send(APP, 8.5)); // the speaker still plays
    s.on_drained(9.0, 0.08);
    assert!(near(Some(s.gate().echo_until), 9.33));
    assert!(!s.may_send(APP, 9.3) && !s.may_send(MIC, 9.3));
    assert!(s.may_send(APP, 9.34) && s.may_send(MIC, 9.34));
    // one prompt at a time, until its turn completes
    s.on_prompt_sent(10.0, false);
    assert!(!s.may_send(APP, 10.1) && !s.tools_allowed());
    s.on_model_text(11.0);
    s.on_turn_done(12.0);
    assert!(s.may_send(APP, 12.1) && s.tools_allowed());
    // an interrupted tool keeps prompts out until it is answered
    s.on_tool_calls(1, 13.0);
    s.on_interrupted(13.5);
    assert!(!s.may_send(APP, 14.0));
    s.on_tool_done(15.0);
    assert!(s.may_send(APP, 15.1));
    s.on_disconnected(16.0);
    use SendKind::*;
    for kind in [MicAudio, UserText, AppPrompt, ToolResponse, Keepalive, Image] {
        assert!(!s.may_send(kind, 17.0));
    }
}

#[test]
fn a_speaker_dry_before_the_turn_is_done_and_the_interrupt_tail() {
    let mut s = online(false);
    s.on_model_audio(1.0);
    s.on_drained(2.0, 0.08); // a short reply, already played
    assert!(s.model_turn());
    s.on_turn_done(2.1);
    assert!(s.turn == Turn::Quiet && near(Some(s.gate().echo_until), 2.33));
    s.on_model_audio(5.0);
    s.on_interrupted(6.0); // flushed: only the device buffer is left
    assert!(near(Some(s.gate().echo_until), 6.0 + 0.08 + 0.25));
}

#[test]
fn the_other_send_kinds() {
    use SendKind::*;
    let mut s = online(false);
    assert!(s.may_send(Keepalive, 1.0) && s.may_send(Image, 1.0));
    s.on_model_audio(2.0);
    assert!(!s.may_send(Keepalive, 2.1) && !s.may_send(Image, 2.1));
    assert!(s.may_send(UserText, 2.1)); // the session interrupts first
    s.on_tool_calls(1, 3.0);
    assert!(s.may_send(ToolResponse, 3.1));
    s.on_tool_done(4.0);
    assert!(s.may_send(Image, 4.1)); // right after its tool response
    s.on_model_audio(5.0);
    assert!(!s.may_send(Image, 5.1));
}

#[test]
fn reply_hold_and_mic() {
    let mut s = online(false);
    s.on_user_speech(1.0);
    assert!(s.may_send(MIC, 1.1));
    s.on_user_speech_end(2.0);
    assert!(!s.may_send(MIC, 2.4) && near(s.next_deadline(), 2.5));
    assert_eq!(s.on_deadline(2.5), [Deadline::HoldOver]);
    assert!(s.may_send(MIC, 2.5));
    s.sleep();
    assert!(!s.may_send(MIC, 3.1) && s.gate().verdict(3.1) == Verdict::Drop);
    s.set_wake_enabled(true);
    assert_eq!(s.gate().verdict(3.1), Verdict::Wake);
}

#[test]
fn auto_sleep_only_with_the_wake_word() {
    assert_eq!(online(false).next_deadline(), None); // nothing pending: no timer at all
    let mut s = online(true);
    assert!(near(s.next_deadline(), 15.0));
    assert!(s.on_deadline(14.9).is_empty() && s.awake());
    assert_eq!(s.on_deadline(15.0), [Deadline::Sleep]);
    assert!(!s.awake() && s.next_deadline().is_none());
    assert!(s.wake(100.0) && !s.wake(100.0));
    s.on_user_speech(101.0);
    assert!(near(s.next_deadline(), 121.0)); // now the stale-turn timer
    s.on_model_audio(102.0);
    s.on_turn_done(103.0);
    s.on_drained(104.0, 0.08);
    let end = s.gate().echo_until;
    assert_eq!(s.on_deadline(end), [Deadline::EchoOver]);
    assert!(near(s.next_deadline(), 119.0));
    s.on_user_text(110.0);
    s.sleep();
    s.on_user_text(112.0); // typed text wakes
    assert!(s.awake() && s.epoch == 2);
}

#[test]
fn wake_holdoff() {
    let mut s = TurnState::new(Tunables { auto_sleep_s: 1.0, wake_holdoff_s: 3.0, ..t() }, true);
    s.on_connected(0.0);
    s.wake(10.0);
    assert!(near(s.next_deadline(), 13.0));
}

#[test]
fn stale_turns() {
    let mut s = online(false);
    s.on_user_speech(1.0);
    assert!(s.on_deadline(20.9).is_empty());
    assert_eq!((s.on_deadline(21.0), s.turn), (vec![Deadline::StaleTurn], Turn::Quiet));
    s.on_model_text(30.0);
    s.on_model_text(40.0); // every server event pushes it back
    assert!(near(s.next_deadline(), 60.0));
    s.on_deadline(60.0);
    s.on_tool_calls(1, 70.0); // a running tool gets its timeout on top
    assert!(near(s.next_deadline(), 120.0));
    assert_eq!(s.on_deadline(120.0), [Deadline::StaleTurn]);
    assert!(s.may_send(APP, 121.0));
    s.on_model_audio(130.0); // a drain that never comes
    s.on_turn_done(131.0);
    assert!(near(s.next_deadline(), 181.0));
    assert_eq!(s.on_deadline(181.0), [Deadline::StaleTurn]);
    assert!(!s.model_turn());
}

#[test]
fn a_long_reply_is_not_stale_while_the_speaker_still_plays_it() {
    let mut s = online(false);
    s.on_model_audio(0.0); // generated faster than it plays; TurnDone comes late
    assert!(s.on_deadline(25.0).is_empty() && s.model_turn());
    s.on_drained(40.0, 0.08);
    assert!(s.on_deadline(41.0).is_empty() && !s.may_send(MIC, 41.0));
    s.on_turn_done(42.0);
    assert_eq!(s.turn, Turn::Quiet);
    s.on_model_audio(50.0); // a TurnDone that never comes
    s.on_drained(51.0, 0.08);
    assert!(near(s.next_deadline(), 71.0));
}

#[test]
fn only_a_turn_with_nothing_to_follow_is_over() {
    let mut s = online(false);
    s.on_model_audio(1.0);
    assert!(!s.reply_over());
    let again: [fn(&mut TurnState); 7] = [
        |s| s.on_model_audio(3.0),
        |s| s.on_user_speech(3.0),
        |s| s.on_user_transcript(3.0),
        |s| s.on_user_text(3.0),
        |s| s.on_prompt_sent(3.0, true),
        |s| s.on_tool_done(3.0),
        |s| s.on_connected(3.0),
    ];
    for next in again {
        s.on_model_audio(1.0);
        s.on_turn_done(2.0);
        s.on_drained(2.0, 0.08);
        assert!(s.reply_over());
        next(&mut s);
        assert!(!s.reply_over());
    }
    s.on_user_text(4.0);
    s.on_turn_done(5.0); // of the reply the text cut off
    assert!(!s.reply_over());
    s.on_tool_calls(1, 6.0);
    s.on_tool_done(7.0);
    s.on_turn_done(8.0); // the model has yet to answer the tool response
    assert!(!s.reply_over());
}

#[test]
fn prompt_cap() {
    let mut s = online(false);
    s.on_prompt_sent(1.0, false);
    assert!(near(s.next_deadline(), 121.0));
    assert_eq!(s.on_deadline(121.0), [Deadline::PromptCap]);
    assert!(s.may_send(APP, 121.0) && s.tools_allowed());
    s.on_prompt_sent(200.0, false);
    s.on_user_transcript(201.0); // a real request may use tools again
    assert!(s.tools_allowed());
}

#[test]
fn a_due_deadline_always_fires_so_the_timer_never_spins() {
    let mut s = online(true);
    s.on_user_speech(1.0);
    s.on_user_speech_end(2.0);
    s.on_prompt_sent(2.0, true);
    let (mut now, mut fired) = (2.0, vec![]);
    while let Some(next) = s.next_deadline() {
        assert!(next >= now);
        now = next;
        let due = s.on_deadline(now);
        assert!(!due.is_empty());
        fired.extend(due);
    }
    assert_eq!(fired, [Deadline::HoldOver, Deadline::StaleTurn, Deadline::Sleep]);
}

#[test]
fn silence_counts_from_boot_until_he_says_something() {
    let mut s = TurnState::new(t(), true);
    assert_eq!(s.last_user(), None);
    s.on_connecting(10.0);
    s.on_connected(11.0);
    assert_eq!(s.last_user(), Some(10.0));
    s.on_user_text(100.0);
    assert_eq!(s.last_user(), Some(100.0));
}

/// An independent shadow of what the server and the speaker are doing. Whatever the order of
/// events, no app prompt and no mic audio may go out meanwhile.
#[test]
fn random_interleaving_never_sends_into_a_model_turn() {
    use rand::{Rng, SeedableRng, rngs::StdRng};
    for seed in 0..200 {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut s = TurnState::new(t(), rng.random_bool(0.5));
        s.set_watch(rng.random_bool(0.5));
        let (mut now, mut generating, mut playing, mut up, mut tools) = (0.0, false, false, false, 0u32);
        for _ in 0..120 {
            now += [0.0, 0.01, 0.1, 0.3, 1.0, 4.0][rng.random_range(0..6)];
            let op = rng.random_range(0..21);
            match op {
                0 => {
                    s.on_connecting(now);
                    s.on_connected(now);
                    up = true;
                }
                1 => {
                    s.on_disconnected(now);
                    (up, generating, tools) = (false, false, 0);
                }
                2 => s.on_user_speech(now),
                3 => s.on_user_speech_end(now),
                4 => s.on_user_transcript(now),
                5 => {
                    s.on_user_text(now); // the session flushed the speaker
                    (generating, playing) = (false, false);
                }
                6 | 7 => {
                    s.on_model_audio(now);
                    (generating, playing) = (true, true);
                }
                8 => {
                    s.on_model_text(now);
                    generating = true;
                }
                9 => {
                    s.on_tool_calls(2, now);
                    generating = true;
                    tools += 2;
                }
                10 => {
                    s.on_tool_done(now);
                    tools = tools.saturating_sub(1);
                }
                11 => {
                    s.on_interrupted(now);
                    (generating, playing) = (false, false);
                }
                12 | 13 => {
                    s.on_turn_done(now);
                    generating = generating && tools > 0; // replies to open calls continue it
                }
                14 => {
                    s.on_drained(now, 0.08);
                    playing = false;
                }
                15 if s.may_send(APP, now) => s.on_prompt_sent(now, false),
                20 => {
                    s.on_barge_in(now); // the session flushed the speaker
                    (generating, playing) = (false, false);
                }
                16 => drop(s.sleep()),
                17 => drop(s.wake(now)),
                18 => s.set_muted(rng.random_bool(0.3)),
                19 => {
                    if let Some(next) = s.next_deadline() {
                        now = next.max(now);
                        if s.on_deadline(now).contains(&Deadline::StaleTurn) {
                            (generating, playing, tools) = (false, false, 0); // the escape
                        }
                    }
                }
                _ => {}
            }
            if generating || playing || tools > 0 || !up {
                assert!(!s.may_send(APP, now), "seed {seed} op {op}");
            }
            if generating || playing {
                assert!(s.model_turn() && !s.may_send(MIC, now), "seed {seed} op {op}");
                assert_ne!(s.gate().verdict(now), Verdict::Send, "seed {seed} op {op}");
            }
        }
    }
}
