//! What the user drew around on the screen, and the question that goes with it.
use alfred_core::bus::{Event, EventKind};
use alfred_core::link::{ClientMsg, ServerEvent as Ev};
use alfred_core::services::{Capture, Prompt, SessionApi};

use crate::rig::{Rig, announce, calls, pcm};

fn crop() -> Event {
    let crop = Capture { jpeg: vec![7], note: "[IMAGE]".into(), context: "[WINDOW]".into() };
    Event::ScreenCrop { crop: Some(crop) }
}
fn typed(text: &str, source: &str) -> Event {
    Event::UserText { text: text.into(), source: source.into() }
}

#[tokio::test(start_paused = true)]
async fn typed_words_and_the_picture_are_one_turn() {
    let r = Rig::new().start().await;
    r.publish(crop()).await;
    assert_eq!(r.sent(), [], "nothing goes out before the question");
    r.publish(typed("what is this", "screen")).await;
    r.publish(Event::ScreenCrop { crop: None }).await;
    let sent = r.sent();
    let [ClientMsg::Image { jpeg, note }] = &sent[..] else { panic!("{sent:?}") };
    assert_eq!(jpeg, &[7]);
    assert!(note.starts_with("[WINDOW]\n[IMAGE]\n\n") && note.ends_with("\n\nwhat is this"), "{note}");
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn the_picture_goes_with_the_first_spoken_words_only() {
    let r = Rig::new().start().await;
    r.publish(crop()).await;
    r.mic.feed(0.0, 3); // a quiet room is no question
    r.settle().await;
    assert_eq!(r.sent(), []);
    r.mic.feed(0.9, 2);
    r.settle().await;
    let sent = r.sent();
    let frames = sent.iter().filter(|m| **m == ClientMsg::Frame(vec![7])).count();
    assert_eq!((frames, r.audio()), (1, 5), "{sent:?}");
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_closed_screen_mode_sends_no_picture() {
    let r = Rig::new().start().await;
    r.publish(crop()).await;
    r.publish(Event::ScreenCrop { crop: None }).await;
    r.publish(typed("hello", "ui")).await;
    assert_eq!(r.sent(), [ClientMsg::Text("hello".into())]);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn typed_words_about_the_screen_stay_out_of_the_memory() {
    let r = Rig::new().start().await;
    r.publish(typed("my hidden plan", "screen")).await;
    r.reply([Ev::OutputText("A hidden answer.".into()), Ev::Audio(pcm())]).await;
    for _ in 0..2 {
        r.push([Ev::InputText("tea please".into())]).await;
        r.reply([Ev::OutputText("Certainly.".into()), Ev::Audio(pcm())]).await;
    }
    r.publish(Event::ShuttingDown).await;
    let kept = r.memory.0.lock().join("\n");
    assert!(kept.contains("tea please") && !kept.contains("hidden"), "{kept}");
    assert!(r.seen(EventKind::Transcript).len() > 4, "they are still shown");
    r.finish();
}

fn frames(r: &Rig) -> usize {
    r.sent().iter().filter(|m| matches!(m, ClientMsg::Frame(_))).count()
}
fn images(r: &Rig) -> usize {
    r.sent().iter().filter(|m| matches!(m, ClientMsg::Image { .. })).count()
}

#[tokio::test(start_paused = true)]
async fn a_noise_does_not_take_the_picture_from_the_typed_question() {
    // Before the first key: the noise may be the question, so the picture goes with it, and again.
    let r = Rig::new().start().await;
    r.publish(crop()).await;
    r.mic.feed(0.9, 3);
    r.settle().await;
    r.publish(typed("what is this", "screen")).await;
    assert_eq!((frames(&r), images(&r), r.texts().len()), (1, 1, 0), "{:?}", r.sent());
    r.finish();

    // While typing nothing that is heard goes out, with push to talk or without.
    for ptt in [false, true] {
        let r = Rig::new().config("push_to_talk_enabled", ptt.into()).start().await;
        r.publish(crop()).await;
        r.publish(Event::ScreenTyping { on: true }).await;
        r.mic.feed(0.9, 3);
        r.settle().await;
        assert_eq!(r.sent(), []);
        r.publish(typed("what is this", "screen")).await;
        r.publish(Event::ScreenCrop { crop: None }).await;
        assert_eq!((r.sent().len(), images(&r)), (1, 1));
        r.mic.feed(0.9, 1);
        r.settle().await;
        assert_eq!(r.audio(), usize::from(!ptt), "the microphone is as before");
        r.finish();
    }
}

#[tokio::test(start_paused = true)]
async fn an_open_question_holds_prompts_and_sleep_back() {
    let r = Rig::new().config("wake_word_enabled", true.into()).start().await;
    r.publish(crop()).await; // wakes him
    r.session.say(Prompt::announce("tea"));
    r.advance(r.t.wake_holdoff_s + r.t.auto_sleep_s * 3.0).await;
    assert!(r.session.is_awake());
    assert_eq!(r.texts(), [] as [String; 0]);
    r.publish(Event::ScreenCrop { crop: None }).await;
    assert_eq!(r.texts(), [announce("tea")]);
    r.reply([Ev::OutputText("Tea.".into()), Ev::Audio(pcm())]).await;
    r.advance(r.t.wake_holdoff_s + r.t.auto_sleep_s).await;
    assert!(!r.session.is_awake());
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn screen_mode_and_the_talk_key_do_not_let_go_for_each_other() {
    let r = Rig::new().config("push_to_talk_enabled", true.into()).start().await;
    let heard = async |r: &Rig| {
        let before = r.audio();
        r.mic.feed(0.9, 1);
        r.settle().await;
        r.audio() > before
    };
    r.publish(Event::PttHeld { down: true }).await;
    r.publish(crop()).await;
    r.publish(Event::ScreenCrop { crop: None }).await;
    assert!(heard(&r).await, "the talk key is still open");
    r.publish(crop()).await;
    r.publish(Event::PttHeld { down: false }).await;
    assert!(heard(&r).await, "screen mode is still open");
    r.publish(Event::ScreenCrop { crop: None }).await;
    assert!(!heard(&r).await);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_late_transcript_does_not_make_the_private_reply_public() {
    let r = Rig::new().tool("save_memory", |t| t, |_, _| Ok("Saved.".into())).start().await;
    r.publish(typed("my hidden plan", "screen")).await;
    r.push([Ev::InputText("hm".into())]).await; // from before the question
    r.push([calls(&[("1", "save_memory")])]).await;
    r.reply([Ev::OutputText("A hidden answer.".into()), Ev::Audio(pcm())]).await;
    // Stopped half-way, and the user speaks before the server ends that turn.
    r.publish(typed("my hidden plan", "screen")).await;
    r.push([Ev::OutputText("Another hidden".into()), Ev::Audio(pcm())]).await;
    r.publish(Event::Interrupt).await;
    for id in ["2", "3"] {
        r.push([Ev::InputText("tea please".into()), calls(&[(id, "save_memory")])]).await;
        r.reply([Ev::OutputText("Certainly.".into()), Ev::Audio(pcm())]).await;
    }
    let replies: Vec<String> = r.replies().into_iter().map(|x| x.1).collect();
    assert_eq!(replies[0], "Not saved: screen questions are not remembered.");
    assert_eq!(replies[1], "Saved.", "{replies:?}");
    r.publish(Event::ShuttingDown).await;
    let kept = r.memory.0.lock().join("\n");
    assert!(kept.contains("tea please") && !kept.contains("hidden"), "{kept}");
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn spoken_words_about_the_screen_stay_out_of_the_memory_too() {
    let r = Rig::new()
        .tool("save_memory", |t| t, |_, _| Ok("Saved.".into()))
        .tool("look_up", |t| t, |_, ctx| Ok(format!("private {}", ctx.private).into()))
        .start()
        .await;
    r.push([Ev::InputText("tea please".into())]).await;
    r.reply([Ev::OutputText("Certainly.".into()), Ev::Audio(pcm())]).await;
    let ask = async |ids: [&str; 2]| {
        r.mic.feed(0.9, 2);
        r.settle().await;
        r.push([Ev::InputText("whose hidden".into())]).await;
        r.push([Ev::InputText(" balance is this".into())]).await;
        r.push([calls(&[(ids[0], "save_memory"), (ids[1], "look_up")])]).await;
        r.reply([Ev::OutputText("A hidden answer.".into()), Ev::Audio(pcm())]).await;
    };
    r.publish(crop()).await;
    ask(["1", "2"]).await;
    ask(["3", "4"]).await; // screen mode is still open: about the same picture
    r.publish(Event::ScreenCrop { crop: None }).await;
    r.push([Ev::InputText("more tea".into()), calls(&[("5", "save_memory"), ("6", "look_up")])]).await;
    r.reply([Ev::OutputText("At once.".into()), Ev::Audio(pcm())]).await;
    let replies: Vec<String> = r.replies().into_iter().map(|x| x.1).collect();
    let no = "Not saved: screen questions are not remembered.";
    assert_eq!(replies, [no, "private true", no, "private true", "Saved.", "private false"]);
    r.publish(Event::ShuttingDown).await;
    let kept = r.memory.0.lock().join("\n");
    assert!(
        kept.contains("tea please") && kept.contains("Certainly.") && kept.contains("more tea"),
        "{kept}"
    );
    assert!(!kept.contains("hidden") && !kept.contains("balance"), "{kept}");
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_tag_the_model_copies_is_neither_shown_nor_kept() {
    let r = Rig::new().start().await;
    r.push([Ev::InputText("the rate please".into())]).await;
    let said = ["[WINDOW_", "CONTEXT: Chrome - Shop] One", " moment."].map(|t| Ev::OutputText(t.into()));
    r.reply(said).await;
    let his: Vec<String> =
        r.transcripts().into_iter().filter(|t| t.0 == alfred_core::bus::Role::Alfred).map(|t| t.1).collect();
    assert_eq!(his, ["One", "One moment.", "One moment."]);
    r.finish();
}
