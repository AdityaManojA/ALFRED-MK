//! Jobs that outlive their turn, what may follow from their results, and sounds that are no words.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use alfred_core::bus::{Event, EventKind};
use alfred_core::link::{ClientMsg, ServerEvent as Ev, ToolCall};
use alfred_core::services::SessionApi;
use alfred_core::{Args, State, ToolCtx, ToolResult, Tunables, json};

use crate::rig::{Rig, Setup, late, pcm};

fn call(id: &str, name: &str, q: &str) -> Ev {
    let args = json!({"q": q}).as_object().cloned().unwrap();
    Ev::ToolCalls(vec![ToolCall { id: id.into(), name: name.into(), args }])
}
/// Works until the test opens the hold, and says what it was asked. `sees`: whether it was stopped.
fn long(setup: Setup, sees: &Arc<AtomicBool>) -> Setup {
    let sees = sees.clone();
    let work = move |a: &Args, c: &ToolCtx| {
        c.services.ext::<crate::rig::Hold>()?.wait();
        sees.store(c.cancel.is_set(), Ordering::SeqCst);
        Ok(format!("done {}", a.str("q")).into())
    };
    setup.tool("long", |t| t.timeout(240.0), work)
}
fn setup() -> Setup {
    long(Rig::new(), &Arc::default())
}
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
/// The model calls `long`, is told that it goes on, and ends its turn.
async fn acknowledged(r: &Rig, id: &str, q: &str) {
    send(r, [call(id, "long", q)]).await;
    wait(r, r.t.long_ack_s).await;
    send(r, [Ev::OutputText("I am on it.".into()), Ev::TurnDone]).await;
}

#[tokio::test(start_paused = true)]
async fn two_jobs_of_one_tool_are_both_told() {
    let r = setup().start().await;
    send(&r, [call("1", "long", "A"), call("2", "long", "B")]).await;
    wait(&r, r.t.long_ack_s).await;
    r.hold.open();
    r.settle().await;
    assert!(r.texts().is_empty(), "he still speaks");
    r.reply([Ev::Audio(pcm())]).await;
    r.reply([Ev::Audio(pcm())]).await;
    let mut told = r.texts();
    told.sort();
    assert_eq!(told, [late("long: done A"), late("long: done B")]);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_late_result_cannot_act_until_the_user_speaks() {
    let r = setup()
        .tool("computer_control", |t| t, |_, _| Ok("typed".into()))
        .tool("calculate", |t| t, |_, _| Ok("42".into()))
        .start()
        .await;
    acknowledged(&r, "1", "page").await;
    r.hold.open();
    r.settle().await;
    assert_eq!(r.texts().len(), 1);
    r.push([call("2", "calculate", "")]).await;
    r.push([Ev::TurnDone]).await; // the reply to the call is a turn of its own
    r.push([call("3", "computer_control", "x")]).await;
    let replies: Vec<String> = r.replies().into_iter().map(|x| x.1).collect();
    assert!(replies[1] == "42" && replies[2].starts_with("Not run."), "{replies:?}");
    r.reply([Ev::Audio(pcm())]).await;
    say(&r, "yes, type it").await;
    r.push([call("4", "computer_control", "x")]).await;
    assert_eq!(r.replies()[3].1, "typed");
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn the_late_answer_to_a_screen_question_stays_private() {
    let r = setup().tool("save_memory", |t| t, |_, _| Ok("Saved.".into())).start().await;
    r.llm.reply("They talked about tea.");
    let text = "ask about my hidden plan".to_owned();
    r.publish(Event::UserText { text, source: "screen".into() }).await;
    acknowledged(&r, "1", "hidden").await;
    for _ in 0..2 {
        say(&r, "tea please").await;
        r.yields().await;
        send(&r, [Ev::OutputText("Certainly.".into()), Ev::TurnDone]).await;
    }
    wait(&r, r.t.user_quiet_s).await;
    r.hold.open();
    r.settle().await;
    assert_eq!(r.texts()[1..], [late("long: done hidden")]);
    r.push([call("2", "save_memory", "")]).await;
    assert!(r.replies()[1].1.starts_with("Not saved"), "{:?}", r.replies());
    r.reply([Ev::OutputText("A hidden answer.".into()), Ev::Audio(pcm())]).await;
    r.publish(Event::ShuttingDown).await;
    let asks = r.llm.asked.lock().join("\n");
    assert!(asks.contains("tea please") && !asks.contains("hidden"), "{asks}");
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_picture_that_comes_late_brings_its_image() {
    let look = |_: &Args, c: &ToolCtx| {
        c.services.ext::<crate::rig::Hold>()?.wait();
        Ok(ToolResult {
            text: "[VISION_ACTIVE]".into(),
            image: Some(vec![7]),
            image_note: "what is this".into(),
            ..Default::default()
        })
    };
    let r = Rig::new().tool("look", |t| t, look).start().await;
    send(&r, [call("1", "look", "")]).await;
    r.core.bus.publish(Event::PttHeld { down: true });
    r.yields().await;
    send(&r, [Ev::TurnDone]).await;
    r.hold.open();
    r.settle().await;
    r.advance(1.0).await;
    let image = ClientMsg::Image { jpeg: vec![7], note: "[VISION_ACTIVE]\n\nwhat is this".into() };
    assert!(r.sent().contains(&image), "{:?}", r.sent());
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_job_that_cannot_be_stopped_is_told_and_not_started_twice() {
    let r = setup().start().await;
    acknowledged(&r, "1", "A").await;
    r.core.bus.publish(Event::Interrupt);
    wait(&r, 2.0).await;
    let toasts = r.seen(EventKind::Toast);
    let [Event::Toast { text, .. }] = &toasts[..] else { panic!("{toasts:?}") };
    assert!(text.starts_with("I stopped waiting for long"), "{text}");
    say(&r, "do it again").await;
    send(&r, [call("2", "long", "A")]).await;
    assert!(r.replies()[1].1.contains("has not ended yet"), "{:?}", r.replies());
    send(&r, [Ev::TurnDone]).await;
    r.hold.open();
    r.settle().await;
    r.advance(1.0).await;
    assert_eq!((r.texts().len(), r.seen(EventKind::Toast).len()), (0, 1));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_job_survives_being_put_to_sleep_by_hand() {
    let stopped = Arc::default();
    let r = long(Rig::new().config("wake_word_enabled", true.into()), &stopped).start().await;
    r.publish(Event::ToggleAwake).await;
    acknowledged(&r, "1", "A").await;
    r.core.bus.publish(Event::ToggleAwake);
    r.yields().await;
    assert!(!r.session.is_awake());
    r.hold.open();
    r.settle().await;
    r.advance(1.0).await;
    assert!(!stopped.load(Ordering::SeqCst));
    assert_eq!(r.texts(), [late("long: done A")]);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_long_cut_in_with_its_words_at_the_end_is_no_echo() {
    let t = Tunables { barge_words_s: 1.0, no_words_loud_s: 30.0, ..Tunables::fast() };
    let r = Rig::new().tunables(t).config("voice_interrupt", true.into()).start().await;
    r.push([Ev::Audio(pcm())]).await;
    r.core.meter.set_out_rms(3000.0);
    r.mic.feed(0.1, 20);
    let shout: Vec<i16> = vec![8000; 512];
    r.mic.feed_pcm(&shout, 0.9, 10);
    r.settle().await;
    r.link.state().allow_barge_in = true;
    r.advance(r.t.out_latency_s).await;
    for _ in 0..8 {
        r.mic.feed_pcm(&shout, 0.9, 1);
        r.settle().await;
        r.advance(r.t.barge_words_s / 2.0).await;
    }
    r.push([Ev::InputText("a long sentence".into())]).await;
    r.advance(r.t.barge_words_s * 2.0).await;
    assert_eq!(r.seen(EventKind::Toast), []);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn the_talk_key_right_after_his_last_word_loses_nothing() {
    let t = Tunables::default();
    let r = Rig::new().tunables(t).config("push_to_talk_enabled", true.into()).start().await;
    r.push([Ev::Audio(pcm()), Ev::TurnDone]).await;
    r.speaker.drain();
    r.settle().await;
    r.publish(Event::PttHeld { down: true }).await;
    for _ in 0..16 {
        r.mic.feed(0.9, 1);
        r.settle().await;
        tokio::time::sleep(std::time::Duration::from_millis(32)).await;
    }
    r.settle().await;
    assert_eq!(r.audio(), 16);
    r.finish();
}

fn overlap() -> Tunables {
    let t = Tunables {
        overlap_s: 0.35,
        reply_held_s: 0.6,
        hangover_s: 1.2,
        stale_turn_s: 20.0,
        ..Tunables::fast()
    };
    Tunables { no_words_loud_s: 30.0, utterance_cap_s: 30.0, ..t }
}

#[tokio::test(start_paused = true)]
async fn noise_does_not_swallow_a_reply_but_words_do() {
    for words in [false, true] {
        let r = Rig::new().tunables(overlap()).start().await;
        r.link.state().noise = true;
        say(&r, "what time is it").await;
        r.push([Ev::Audio(pcm()), Ev::OutputText("Noon.".into())]).await;
        for i in 0..9 {
            r.mic.feed(0.9, 1);
            r.advance(0.1).await;
            if words && i == 3 {
                r.push([Ev::InputText(" in Pune".into())]).await;
            }
        }
        assert_eq!(r.speaker.count("play"), 0);
        r.push([Ev::TurnDone]).await; // nothing interrupted it
        assert_eq!(r.speaker.count("play"), usize::from(!words));
        r.finish();
    }
}

#[tokio::test(start_paused = true)]
async fn talk_in_the_room_does_not_hold_listening_open() {
    let t = Tunables { hangover_s: 1.2, stale_turn_s: 20.0, utterance_cap_s: 2.0, ..Tunables::fast() };
    let r = Rig::new().tunables(t).start().await;
    say(&r, "hello").await;
    for _ in 0..19 {
        r.mic.feed(0.2, 1);
        r.advance(0.1).await;
    }
    assert_eq!(r.session.state(), State::Listening);
    r.advance(0.1).await;
    assert_eq!((r.session.state(), r.sent().last()), (State::Idle, Some(&ClientMsg::AudioEnd)));
    // words that keep coming get four times as long
    say(&r, "well").await;
    for i in 0..76 {
        r.mic.feed(0.9, 1);
        r.advance(0.1).await;
        if i % 10 == 0 {
            r.push([Ev::InputText("and".into())]).await;
        }
    }
    assert_eq!(r.session.state(), State::Listening);
    r.advance(0.5).await;
    assert_eq!(r.session.state(), State::Idle);
    r.finish();
}
