//! What the user drew around on the screen, and the question that goes with it.
use alfred_core::bus::{Event, EventKind};
use alfred_core::link::{ClientMsg, ServerEvent as Ev};
use alfred_core::services::Capture;

use crate::rig::{Rig, pcm};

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
    r.llm.reply("They talked about tea.");
    r.publish(typed("my hidden plan", "screen")).await;
    r.reply([Ev::OutputText("A hidden answer.".into()), Ev::Audio(pcm())]).await;
    for _ in 0..2 {
        r.push([Ev::InputText("tea please".into())]).await;
        r.reply([Ev::OutputText("Certainly.".into()), Ev::Audio(pcm())]).await;
    }
    r.publish(Event::ShuttingDown).await;
    let asks = r.llm.asked.lock().join("\n");
    assert!(asks.contains("tea please") && !asks.contains("hidden"), "{asks}");
    assert!(r.seen(EventKind::Transcript).len() > 4, "they are still shown");
    r.finish();
}
