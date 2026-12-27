//! What comes after its connection or its turn is gone.
use alfred_core::bus::{Level, Role};
use alfred_core::link::ServerEvent as Ev;
use alfred_core::services::SessionApi;
use alfred_core::{Event, EventKind, State};

use crate::rig::{self, Rig, calls, pcm};

#[tokio::test(start_paused = true)]
async fn work_that_outlives_its_connection_is_told_on_the_next_one() {
    let hold = |_: &alfred_core::Args, c: &alfred_core::ToolCtx| {
        c.services.ext::<rig::Hold>()?.wait();
        Ok("File converted.".into())
    };
    let r = Rig::new().tool("convert", |t| t.timeout(60.0), hold).start().await;
    r.link.push([Ok(calls(&[("1", "convert")]))]);
    r.yields().await;
    r.link.close(Some(1006), "connection reset by peer");
    r.yields().await;
    assert_eq!(r.session.state(), State::Offline);
    tokio::time::sleep(std::time::Duration::from_secs_f64(r.t.backoff_cap_s)).await;
    while !r.link.connected() {
        std::thread::sleep(std::time::Duration::from_millis(1)); // the setup is built on a thread
        r.yields().await;
    }
    r.hold.open();
    r.settle().await;
    assert_eq!(r.replies(), []); // the new connection knows nothing of the call
    assert_eq!(r.texts(), ["[Background Task Result] convert: File converted."]);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_result_that_waited_behind_a_slower_tool_survives_the_connection_too() {
    let hold = |_: &alfred_core::Args, c: &alfred_core::ToolCtx| {
        c.services.ext::<rig::Hold>()?.wait();
        Ok("slow done".into())
    };
    let r = Rig::new()
        .tool("slow", |t| t.timeout(60.0), hold)
        .tool("fast", |t| t, |_, _| Ok("fast done".into()))
        .start()
        .await;
    r.link.push([Ok(calls(&[("1", "slow"), ("2", "fast")]))]);
    for _ in 0..50 {
        r.yields().await; // "fast" runs on a real thread
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    r.link.close(Some(1006), "connection reset by peer");
    r.yields().await;
    let told = Event::Toast { text: "fast: fast done".into(), level: Level::Info };
    assert_eq!(r.last(EventKind::Toast), Some(told)); // offline, so it is shown
    r.finish();
}

// ---- transcripts that trail their turn ----
#[tokio::test(start_paused = true)]
async fn late_transcript_text_does_not_reopen_the_turn() {
    let r = Rig::new().start().await;
    let paths = &r.core.paths;
    alfred_core::logging::setup(paths, std::sync::Arc::new(Vec::new), false).unwrap();
    let text = |t: &str| Ev::OutputText(t.into());
    // after the speaker ran dry
    r.reply([Ev::Audio(pcm()), text("Good")]).await;
    r.push([text(" morning.")]).await;
    assert_eq!(r.session.state(), State::Idle);
    let whole = (Role::Alfred, "Good morning.".to_owned(), true);
    assert_eq!(r.transcripts().last(), Some(&whole));
    let count = r.transcripts().len();
    r.push([text(" morning.")]).await; // sent again
    assert_eq!((r.transcripts().len(), r.session.state()), (count, State::Idle));
    // while the speaker still plays
    r.push([Ev::Audio(pcm()), Ev::TurnDone, text("Bye.")]).await;
    assert_eq!(r.session.state(), State::Speaking);
    r.speaker.drain();
    r.settle().await;
    assert_eq!(r.session.state(), State::Idle);
    // a new request opens a turn with text alone again
    r.push([Ev::InputText("hello".into()), text("Hi")]).await;
    assert_eq!(r.session.state(), State::Thinking);
    let log = std::fs::read_to_string(paths.log_dir().join("chat.log")).unwrap();
    let said: Vec<&str> = log.lines().filter_map(|l| l.splitn(3, ' ').nth(2)).collect();
    let has = |line: &str| said.iter().any(|s| s.ends_with(line));
    assert!(has(": Good") && has(": ... morning.") && has("User: hello"), "{log}");
    r.finish();
}

// ---- the talk after it is over ----
#[tokio::test(start_paused = true)]
async fn sleep_keeps_the_talk_marks_typed_text_and_learns() {
    let r = Rig::new().start().await;
    r.push([Ev::InputText("tea please".into())]).await;
    r.reply([Ev::OutputText("Certainly.".into()), Ev::Audio(pcm())]).await;
    r.session.send_user_text("a pasted letter", "ui");
    r.settle().await;
    r.reply([Ev::OutputText("I see.".into()), Ev::Audio(pcm())]).await;
    r.session.sleep("asked");
    r.settle().await;
    let want = "User: tea please\nAlfred: Certainly.\nUser (typed): a pasted letter\nAlfred: I see.";
    assert_eq!(*r.memory.0.lock(), [want]);
    assert_eq!(*r.llm.asked.lock(), ["learn"]);
    assert!(r.transcripts().contains(&(Role::User, "a pasted letter".into(), true)));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_cleared_chat_is_not_kept() {
    let r = Rig::new().start().await;
    for _ in 0..2 {
        r.push([Ev::InputText("tea please".into())]).await;
        r.reply([Ev::OutputText("Certainly.".into()), Ev::Audio(pcm())]).await;
    }
    r.session.clear_chat();
    r.settle().await;
    r.session.sleep("asked");
    r.settle().await;
    assert!(r.memory.0.lock().is_empty() && r.llm.asked.lock().is_empty());
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_slow_model_after_sleep_does_not_hold_up_quitting() {
    let r = Rig::new().start().await;
    for _ in 0..2 {
        r.push([Ev::InputText("tea please".into())]).await;
        r.reply([Ev::OutputText("Certainly.".into()), Ev::Audio(pcm())]).await;
    }
    *r.memory.1.lock() = Some(r.hold.clone());
    r.session.sleep("asked");
    let begun = tokio::time::Instant::now();
    r.core.bus.publish(Event::ShuttingDown);
    // settle() would wait for the model, and time must not pass: the goodbye has a limit
    for _ in 0..2000 {
        if r.ended() && !r.llm.asked.lock().is_empty() {
            break;
        }
        r.yields().await;
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(*r.llm.asked.lock(), ["learn"]);
    assert!(r.ended() && begun.elapsed().is_zero());
    r.finish();
}
