//! What a sleeping Alfred is told, and a new chat.
use alfred_core::link::ServerEvent as Ev;
use alfred_core::services::{Prompt, SessionApi};
use alfred_core::{Event, EventKind, State, Tunables, json};

use crate::rig::{Rig, calls, pcm};

#[tokio::test(start_paused = true)]
async fn a_long_job_said_to_a_parked_alfred_is_not_cut_off() {
    let r = Rig::new()
        .config("wake_word_enabled", json!(true))
        .tunables(Tunables::default())
        .tool("echo", |t| t.repeat(99), |_, _| Ok("hi".into()))
        .start()
        .await;
    assert!(!r.session.is_offline());
    r.advance(700.0).await;
    assert!(!r.link.connected() && r.session.state() == State::Offline);
    assert!(!r.session.is_offline(), "parked: a prompt still reaches him");
    r.session.say(Prompt::tagged("SCHEDULED_JOB", "Scheduled job: news").tools_allowed());
    r.settle().await;
    for id in ["1", "2", "3", "4", "5", "6", "7"] {
        r.push([calls(&[(id, "echo")])]).await;
        r.advance(6.0).await;
    }
    assert_eq!((r.handles().len(), r.texts().len(), r.replies().len()), (2, 1, 7));
    r.reply([Ev::Audio(pcm())]).await;
    r.advance(500.0).await;
    assert!(r.link.connected());
    r.advance(200.0).await;
    assert!(!r.link.connected() && !r.session.is_awake(), "then he rests again");
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_model_turn_of_a_sleeping_alfred_keeps_the_link() {
    let t = Tunables { asleep_close_s: 0.2, keepalive_s: 0.05, stale_turn_s: 5.0, ..Tunables::fast() };
    let r = Rig::new().config("wake_word_enabled", json!(true)).tunables(t).start().await;
    r.session.say(Prompt::announce("tea"));
    r.settle().await;
    r.push([Ev::Audio(pcm())]).await;
    r.advance(1.0).await;
    assert!(r.link.connected());
    r.reply([]).await;
    r.advance(1.0).await;
    assert!(!r.link.connected());
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_new_chat_learns_from_the_old_one_and_stops_talking() {
    let r = Rig::new().start().await;
    r.push([Ev::Resumable("h1".into()), Ev::InputText("my sister is called Priya".into())]).await;
    r.reply([Ev::OutputText("Noted.".into()), Ev::Audio(pcm())]).await;
    r.push([Ev::InputText("tell me about tea".into())]).await;
    r.push([Ev::OutputText("Tea is".into()), Ev::Audio(pcm())]).await;
    r.publish(Event::NewChat).await;
    let talk = "User: my sister is called Priya\nAlfred: Noted.\nUser: tell me about tea\nAlfred: Tea is";
    assert_eq!(*r.memory.0.lock(), [talk]);
    assert_eq!((r.speaker.count("flush"), r.session.state()), (1, State::Idle));
    assert_eq!((r.handles(), r.seen(EventKind::ChatCleared).len()), (vec![None, None], 1));
    r.finish();
}
