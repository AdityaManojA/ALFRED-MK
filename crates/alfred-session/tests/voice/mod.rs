//! Stop, the talk key, long tools, replies over the user, noise, talking over him, text only.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use alfred_core::bus::{Event, EventKind};
use alfred_core::link::{ClientMsg, LIVE_MODEL, LinkClosed, ServerEvent as Ev};
use alfred_core::services::{Prompt, SessionApi};
use alfred_core::{Args, State, ToolCtx, Tunables};

use crate::rig::{self, Rig, Setup, announce, calls, pcm};

fn long(setup: Setup, stopped: &Arc<AtomicBool>) -> Setup {
    let stopped = stopped.clone();
    let hold = move |_: &Args, c: &ToolCtx| {
        c.services.ext::<rig::Hold>()?.wait();
        stopped.store(c.cancel.is_set(), Ordering::SeqCst);
        Ok("done".into())
    };
    setup.tool("long", |t| t.timeout(240.0), hold)
}
async fn call_long(r: &Rig) {
    r.link.push([Ok(calls(&[("1", "long")]))]);
    r.yields().await;
    r.running(1).await;
}
/// Time passes while a tool still runs.
async fn wait(r: &Rig, secs: f64) {
    tokio::time::sleep(std::time::Duration::from_secs_f64(secs + 0.003)).await;
    r.yields().await;
}
async fn send(r: &Rig, events: impl IntoIterator<Item = Ev>) {
    r.link.push(events.into_iter().map(Ok));
    r.yields().await;
}
async fn say(r: &Rig, text: &str) {
    r.mic.feed(0.9, 2);
    r.yields().await;
    send(r, [Ev::InputText(text.into())]).await;
}

#[tokio::test(start_paused = true)]
async fn stop_cancels_a_running_tool_and_says_nothing_later() {
    let stopped = Arc::default();
    let r = long(Rig::new(), &stopped).start().await;
    call_long(&r).await;
    r.core.bus.publish(Event::Interrupt);
    r.yields().await;
    let replies = r.replies();
    assert!(replies.len() == 1 && replies[0].1.starts_with("[STOPPED]"), "{replies:?}");
    send(&r, [Ev::Audio(pcm()), Ev::TurnDone]).await;
    assert_eq!(r.speaker.count("play"), 0, "what he says about it is not wanted");
    r.hold.open();
    r.settle().await;
    assert!(stopped.load(Ordering::SeqCst));
    r.advance(1.0).await;
    assert_eq!((r.replies().len(), r.texts()), (1, vec![]));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn after_a_stop_the_answer_to_the_next_words_is_heard() {
    let r = long(Rig::new(), &Arc::default()).start().await;
    call_long(&r).await;
    r.core.bus.publish(Event::Interrupt);
    r.yields().await;
    r.link.state().allow_barge_in = true;
    say(&r, "what time is it").await; // the server never closed the stopped turn
    send(&r, [Ev::Audio(pcm())]).await;
    assert_eq!(r.speaker.count("play"), 1);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_long_tool_is_acknowledged_and_the_mic_opens() {
    let stopped = Arc::default();
    let r = long(Rig::new(), &stopped).start().await;
    call_long(&r).await;
    wait(&r, r.t.long_ack_s).await;
    assert!(r.replies()[0].1.starts_with("Still working on long"));
    send(&r, [Ev::Audio(pcm()), Ev::TurnDone]).await;
    r.speaker.drain();
    wait(&r, r.t.out_latency_s + r.t.echo_tail_s + r.t.user_quiet_s).await;
    r.session.say(Prompt::announce("tea"));
    r.yields().await;
    assert_eq!(r.texts(), [announce("tea")]);
    send(&r, [Ev::TurnDone]).await;
    say(&r, "do it again").await;
    assert!(r.audio() >= 2);
    // the same work twice at once is refused
    send(&r, [calls(&[("2", "long")])]).await;
    assert!(r.replies()[1].1.contains("still running"), "{:?}", r.replies());
    send(&r, [Ev::TurnDone]).await;
    r.hold.open();
    r.settle().await;
    r.advance(1.0).await;
    assert_eq!(r.texts().last().unwrap(), &rig::late("long: done"));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn stop_reaches_a_job_already_in_the_background() {
    for spoken in [None, Some("Stop."), Some("stop the music")] {
        let stopped = Arc::default();
        let r = long(Rig::new(), &stopped).start().await;
        call_long(&r).await;
        wait(&r, r.t.long_ack_s).await;
        send(&r, [Ev::TurnDone]).await;
        match spoken {
            None => r.core.bus.publish(Event::Interrupt),
            Some(words) => {
                say(&r, words).await;
                send(&r, [Ev::Audio(pcm()), Ev::TurnDone]).await;
            }
        }
        r.yields().await;
        r.hold.open();
        r.settle().await;
        let music = spoken == Some("stop the music");
        assert_eq!(stopped.load(Ordering::SeqCst), !music, "{spoken:?}");
        assert_eq!(r.speaker.count("play"), usize::from(music));
        assert_ne!(r.session.state(), State::Listening);
        r.finish();
    }
}

#[tokio::test(start_paused = true)]
async fn the_servers_interrupt_leaves_tools_alone() {
    let stopped = Arc::default();
    let r = long(Rig::new(), &stopped).start().await;
    call_long(&r).await;
    send(&r, [Ev::Interrupted]).await;
    r.hold.open();
    r.settle().await;
    assert!(!stopped.load(Ordering::SeqCst));
    assert_eq!(r.replies()[0].1, "done");
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn the_talk_key_cuts_in_and_the_first_words_arrive() {
    let stopped = Arc::default();
    let r = long(Rig::new(), &stopped).config("push_to_talk_enabled", true.into()).start().await;
    send(&r, [Ev::Audio(pcm())]).await;
    call_long(&r).await;
    r.core.bus.publish(Event::PttHeld { down: true });
    r.yields().await;
    assert_eq!(r.speaker.count("flush"), 1);
    assert!(r.replies()[0].1.starts_with("Still working"));
    r.mic.feed(0.9, 3); // the speaker's own delay is not over
    r.yields().await;
    assert_eq!(r.audio(), 0);
    wait(&r, r.t.out_latency_s).await;
    r.link.state().allow_barge_in = true;
    r.mic.feed(0.9, 1);
    r.yields().await;
    assert_eq!(r.audio(), 4);
    r.hold.open();
    r.settle().await;
    assert!(!stopped.load(Ordering::SeqCst), "the work goes on");
    r.finish();
}

fn overlap() -> Tunables {
    Tunables {
        overlap_s: 0.35,
        reply_held_s: 0.6,
        hangover_s: 1.2,
        stale_turn_s: 20.0,
        no_words_loud_s: 30.0,
        ..Tunables::fast()
    }
}

#[tokio::test(start_paused = true)]
async fn a_reply_over_the_user_waits_and_is_played_when_he_is_done() {
    let r = Rig::new().tunables(overlap()).start().await;
    r.mic.feed(0.9, 2);
    r.settle().await;
    r.push([Ev::Audio(pcm()), Ev::OutputText("Yes.".into()), Ev::TurnDone]).await;
    assert_eq!(r.speaker.count("play"), 0);
    r.advance(0.35).await;
    assert_eq!((r.speaker.count("play"), r.session.state()), (1, State::Speaking));
    assert!(r.transcripts().iter().any(|t| t.1 == "Yes." && t.2));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_reply_over_the_user_is_dropped_when_he_goes_on() {
    let r = Rig::new().tunables(overlap()).start().await;
    r.mic.feed(0.9, 2);
    r.settle().await;
    r.push([Ev::Audio(pcm())]).await;
    r.link.state().allow_barge_in = true;
    for _ in 0..7 {
        r.mic.feed(0.9, 1);
        r.advance(0.1).await;
    }
    assert_eq!((r.speaker.count("play"), r.session.state()), (0, State::Listening));
    assert_eq!(r.audio(), 9, "all of it reaches the server");
    r.push([Ev::Audio(pcm())]).await;
    r.advance(0.35).await;
    assert_eq!(r.speaker.count("play"), 1, "the next reply is played");
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_sound_without_words_ends_the_turn() {
    let t = Tunables { hangover_s: 1.2, ..Tunables::fast() };
    let r = Rig::new().tunables(t).start().await;
    r.mic.feed(0.0, 8); // the room
    r.mic.feed(0.2, 2);
    r.settle().await;
    assert_eq!(r.session.state(), State::Listening);
    r.advance(r.t.no_words_s).await;
    assert_eq!(r.session.state(), State::Idle);
    assert_eq!(r.sent().last(), Some(&ClientMsg::AudioEnd));
    // clear speech gets longer: its words may come only at its end
    r.mic.feed(0.9, 1);
    r.settle().await;
    r.advance(r.t.no_words_s).await;
    assert_eq!(r.session.state(), State::Listening);
    r.advance(r.t.no_words_loud_s).await;
    assert_eq!(r.session.state(), State::Idle);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn speech_while_connecting_arrives_after_connecting() {
    let t = Tunables { keepalive_s: 20.0, ..Tunables::fast() };
    let r = Rig::new().tunables(t).start().await;
    r.link.state().hang = true;
    r.link.close(Some(1001), "going away");
    r.yields().await;
    for _ in 0..2000 {
        if r.link.state().setups.len() == 2 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
        r.yields().await;
    }
    r.mic.feed(0.9, 100);
    r.yields().await;
    assert_eq!(r.audio(), 0);
    r.link.state().hang = false;
    r.advance(r.t.connect_timeout_s + r.t.backoff_cap_s).await;
    assert_eq!(r.audio(), 100);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn the_question_after_the_wake_word_is_sent_whole() {
    let r = Rig::new().config("wake_word_enabled", true.into()).start().await;
    r.mic.feed(0.9, 60); // "Alfred, what" before the detector is sure
    r.wake.hear();
    r.settle().await;
    r.mic.feed(0.9, 1);
    r.settle().await;
    assert_eq!(r.audio(), r.t.wake_preroll_blocks + 1);
    r.session.sleep("test");
    r.settle().await;
    r.mic.feed(0.9, 60);
    r.publish(Event::ToggleAwake).await;
    r.mic.feed(0.9, 1);
    r.settle().await;
    assert_eq!(r.audio(), r.t.wake_preroll_blocks + 2, "woken by hand: nothing from before is sent");
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn talking_over_him_cuts_him_off_only_when_it_is_on() {
    for on in [false, true] {
        let r = Rig::new().config("voice_interrupt", on.into()).start().await;
        r.push([Ev::Audio(pcm())]).await;
        r.core.meter.set_out_rms(3000.0);
        r.mic.feed(0.1, 20); // his echo
        let shout: Vec<i16> = vec![8000; 512];
        r.mic.feed_pcm(&shout, 0.9, 10);
        r.settle().await;
        assert_eq!(r.speaker.count("flush"), usize::from(on));
        assert_eq!(r.audio(), 0);
        if on {
            r.link.state().allow_barge_in = true;
            r.advance(r.t.out_latency_s).await;
            r.mic.feed_pcm(&shout, 0.9, 1);
            r.settle().await;
            assert!(r.audio() >= 11, "the words that cut in arrive");
            // no words came: it was an echo after all
            r.advance(r.t.barge_words_s).await;
            assert_eq!(r.seen(EventKind::Toast).len(), 1);
            r.reply([Ev::Audio(pcm())]).await;
            let before = r.speaker.count("flush");
            r.push([Ev::Audio(pcm())]).await;
            r.mic.feed(0.1, 20);
            r.mic.feed_pcm(&shout, 0.9, 10);
            r.settle().await;
            assert_eq!(r.speaker.count("flush"), before, "off for now");
            r.set("voice_interrupt", false.into()).await;
            r.set("voice_interrupt", true.into()).await;
            r.reply([Ev::Audio(pcm())]).await;
            r.push([Ev::Audio(pcm())]).await;
            let before = r.speaker.count("flush");
            r.mic.feed(0.1, 20);
            r.mic.feed_pcm(&shout, 0.9, 10);
            r.settle().await;
            assert_eq!(r.speaker.count("flush"), before + 1, "switched off and on: it listens again");
        }
        r.finish();
    }
}

#[tokio::test(start_paused = true)]
async fn text_only_plays_nothing_and_a_sample_still_plays() {
    let r = Rig::new().config("text_only", true.into()).start().await;
    r.push([Ev::Audio(pcm()), Ev::OutputText("Hello.".into()), Ev::TurnDone]).await;
    assert_eq!((r.speaker.count("play"), r.session.state()), (0, State::Idle));
    assert!(r.transcripts().iter().any(|t| t.1 == "Hello." && t.2));
    r.session.play(pcm());
    r.settle().await;
    r.mic.feed(0.9, 2);
    r.settle().await;
    assert_eq!((r.speaker.count("play"), r.audio(), r.session.state()), (1, 0, State::Speaking));
    r.speaker.drain();
    r.advance(1.0).await;
    assert_eq!(r.session.state(), State::Idle);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn other_sound_is_lowered_while_the_user_talks_when_asked() {
    for on in [false, true] {
        let r = Rig::new().config("duck_while_listening", on.into()).start().await;
        say(&r, "hello").await;
        r.settle().await;
        assert_eq!(r.ducker.count("duck"), usize::from(on));
        r.finish();
    }
}

#[tokio::test(start_paused = true)]
async fn a_used_up_quota_keeps_handle_and_features_and_is_told_once() {
    let r = Rig::new().start().await;
    r.push([Ev::Resumable("h1".into())]).await;
    for _ in 0..2 {
        r.link.close(Some(1011), "You exceeded your current quota. Please retry in 0.2s.");
        r.yields().await;
        r.settle().await;
        r.advance(1.3).await;
    }
    assert_eq!(r.handles(), [None, Some("h1".into()), Some("h1".into())]);
    assert!(r.link.state().setups.iter().all(|s| s.tier == 0));
    assert_eq!(r.seen(EventKind::Toast).len(), 1);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_refused_live_model_falls_back_once() {
    let refused = LinkClosed { code: Some(1008), reason: "model is not supported".into() };
    let setup = Rig::new().config("model_live", "gemini-4-live".into());
    setup.link.state().fail_connect.extend([refused.clone(), refused]);
    let r = setup.start().await;
    r.advance(1.0).await;
    let models: Vec<_> = r.link.state().setups.iter().map(|s| (s.model.clone(), s.tier)).collect();
    assert_eq!(
        models,
        [("models/gemini-4-live".into(), 0), ("models/gemini-4-live".into(), 1), (LIVE_MODEL.into(), 0)]
    );
    assert!(r.link.connected());
    r.set("model_live", "gemini-5-live".into()).await;
    r.set("model_live", "gemini-4-live".into()).await;
    let last = r.link.state().setups.last().map(|s| (s.model.clone(), s.tier));
    assert_eq!(last, Some(("models/gemini-4-live".into(), 0)), "chosen again: tried again");
    r.finish();
}
