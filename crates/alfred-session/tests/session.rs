//! Session rules 1-10 against the fake link, fake audio and tokio's paused clock.
mod asleep;
mod fake_link;
mod jobs;
mod late;
mod recorded;
mod rig;
mod screen_mode;
mod voice;

use alfred_core::bus::{Level, Link, Role};
use alfred_core::link::{ClientMsg, ServerEvent as Ev};
use alfred_core::services::{Prompt, SessionApi};
use alfred_core::tool::{Scheduling, Then};
use alfred_core::{Event, EventKind, State, ToolResult, Tunables, json};
use rig::{Rig, announce, calls, pcm};

// ---- rule 1 and the self-interruption invariant ----
#[tokio::test(start_paused = true)]
async fn rule1_nothing_from_the_app_is_sent_during_a_model_turn() {
    let r = Rig::new().start().await;
    r.push([Ev::Audio(pcm()), Ev::OutputText("Working on it.".into())]).await;
    r.session.say(Prompt::announce("the timer is done"));
    r.session.send_image(vec![1], "[SCREEN MONITOR CHECK]");
    r.mic.feed(0.9, 5);
    r.advance(r.t.keepalive_s / 2.0).await;
    assert_eq!(r.sent(), []); // no text, no mic, no image, no keepalive
    assert!(r.session.is_busy() && r.session.state() == State::Speaking);
    r.finish();
}

#[test]
fn rule1_only_out_touches_the_link() {
    let others = [
        include_str!("../src/session.rs"),
        include_str!("../src/turn.rs"),
        include_str!("../src/dispatch.rs"),
        include_str!("../src/lib.rs"),
    ];
    for src in others {
        assert!(
            !src.contains("send_timeout") && !src.contains("try_send") && !src.contains("Sender<ClientMsg>")
        );
    }
    assert_eq!(include_str!("../src/out.rs").matches("send_timeout(").count(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_prompt_said_during_speech_waits_for_the_speaker_and_the_echo_tail() {
    let r = Rig::new().start().await;
    r.push([Ev::Audio(pcm())]).await;
    r.session.say(Prompt::announce("the timer is done"));
    r.push([Ev::TurnDone]).await;
    assert!(r.texts().is_empty()); // the server is done, the speaker is not
    r.speaker.drain();
    r.settle().await;
    assert!(r.texts().is_empty()); // inside the echo tail
    r.advance(r.t.out_latency_s + r.t.echo_tail_s).await;
    assert_eq!(r.texts(), [announce("the timer is done")]);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn one_prompt_at_a_time_and_keyed_prompts_replace() {
    let r = Rig::new().start().await;
    r.session.say(Prompt::announce("first"));
    r.session.say(Prompt::announce("old").key("k"));
    r.session.say(Prompt::announce("new").key("k"));
    r.settle().await;
    assert_eq!(r.texts(), [announce("first")]); // the next waits for this turn to complete
    r.reply([Ev::Audio(pcm())]).await;
    assert_eq!(r.texts(), [announce("first"), announce("new")]);
    r.reply([Ev::Audio(pcm())]).await;
    r.session.say(Prompt::tagged("SYSTEM_ALERT", "ping"));
    r.settle().await;
    assert_eq!(r.texts()[2], "[SYSTEM_ALERT] ping");
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn offline_and_expired_prompts_become_toasts() {
    let r = Rig::new().start().await;
    r.push([Ev::Audio(pcm())]).await; // a model turn that never lets the prompt out
    r.session.say(Prompt::announce("too late").ttl(0.05));
    r.advance(0.1).await;
    r.reply([Ev::Audio(pcm())]).await;
    let toast = |text: &str| Event::Toast { text: text.into(), level: Level::Info };
    assert_eq!((r.texts().len(), r.last(EventKind::Toast)), (0, Some(toast("too late"))));
    r.link.close(Some(1006), "connection reset");
    r.settle().await;
    r.session.say(Prompt::announce("nobody home"));
    r.settle().await;
    assert_eq!(r.last(EventKind::Toast), Some(toast("nobody home")));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_queued_image_does_not_slip_in_behind_the_response_of_another_tool() {
    let r = Rig::new().tool("echo", |t| t, |_, _| Ok("hi".into())).start().await;
    r.push([Ev::OutputText("Let me see.".into())]).await;
    r.session.send_image(vec![1], "[SCREEN MONITOR CHECK]");
    r.push([calls(&[("1", "echo")])]).await;
    assert_eq!(r.sent().len(), 1); // the response alone
    r.reply([Ev::Audio(pcm())]).await;
    assert!(matches!(r.sent().last(), Some(ClientMsg::Image { .. })));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn after_stop_a_prompt_waits_until_the_server_is_done_too() {
    // No keepalive in the last part, where the fake never hears that the turn is over.
    let r = Rig::new().tunables(Tunables { keepalive_s: 20.0, ..Tunables::fast() }).start().await;
    r.push([Ev::Audio(pcm())]).await;
    r.publish(Event::Interrupt).await;
    r.session.say(Prompt::announce("tea"));
    r.advance(0.1).await;
    assert!(r.texts().is_empty()); // the server still generates the stopped reply
    r.push([Ev::TurnDone]).await;
    assert_eq!(r.texts(), [announce("tea")]);
    // the end of a stopped reply that never comes must not cost the next reply
    r.push([Ev::Audio(pcm())]).await;
    r.publish(Event::Interrupt).await;
    r.advance(r.t.stale_turn_s).await;
    r.push([Ev::Audio(pcm())]).await;
    assert_eq!(r.speaker.count("play"), 3);
    r.finish();
}

// ---- user input ----
#[tokio::test(start_paused = true)]
async fn text_typed_while_the_link_dies_reaches_the_next_one() {
    let r = Rig::new().start().await;
    r.link.close(Some(1001), "going away");
    r.session.send_user_text("hello", "ui"); // handled before the close is seen
    r.yields().await;
    r.settle().await;
    assert_eq!((r.handles().len(), r.texts()), (2, vec!["hello".to_owned()]));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn typed_text_interrupts_then_sends() {
    let r = Rig::new().start().await;
    r.push([Ev::Audio(pcm()), Ev::OutputText("A very long answer".into())]).await;
    r.link.state().allow_barge_in = true;
    r.publish(Event::UserText { text: "stop, what time is it".into(), source: "ui".into() }).await;
    assert!(r.speaker.count("flush") >= 1);
    assert_eq!(r.texts(), ["stop, what time is it"]);
    assert_eq!(r.session.seconds_since_user(), 0.0);
    let finals: Vec<(Role, String)> =
        r.transcripts().into_iter().filter(|t| t.2).map(|t| (t.0, t.1)).collect();
    let want = [(Role::Alfred, "A very long answer"), (Role::User, "stop, what time is it")];
    assert_eq!(finals, want.map(|(who, text)| (who, text.to_owned())));
    r.push([Ev::Audio(pcm())]).await; // the answer to the typed text is played
    assert_eq!(r.speaker.count("play"), 2);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn rule3_interrupted_flushes_and_stop_drops_the_rest_of_the_reply() {
    let r = Rig::new().start().await;
    r.push([Ev::Audio(pcm()), Ev::Interrupted]).await;
    assert_eq!((r.speaker.count("flush"), r.session.state()), (1, State::Idle));
    r.push([Ev::TurnDone, Ev::Audio(pcm())]).await;
    r.publish(Event::Interrupt).await;
    assert_eq!(r.speaker.count("flush"), 2);
    r.push([Ev::Audio(pcm()), Ev::Audio(pcm())]).await;
    assert_eq!(r.speaker.count("play"), 2);
    r.push([Ev::TurnDone, Ev::Audio(pcm())]).await; // the next turn plays again
    assert_eq!(r.speaker.count("play"), 3);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn rule2_rule9_mic_preroll_one_stream_end_and_transcripts() {
    let r = Rig::new().start().await;
    r.mic.feed(0.0, 3);
    r.mic.feed(0.5, 1);
    r.settle().await;
    assert_eq!((r.audio(), r.session.state()), (4, State::Listening));
    r.advance(r.t.hangover_s).await;
    r.mic.feed(0.0, 3);
    r.settle().await;
    assert_eq!((r.audio(), r.sent().last()), (4, Some(&ClientMsg::AudioEnd)));
    assert_eq!(r.sent().len(), 5);
    r.push([Ev::InputText("what time".into()), Ev::InputText(" is it".into()), Ev::Audio(pcm())]).await;
    r.mic.feed(0.9, 3); // the model is speaking: the mic is shut
    r.settle().await;
    assert_eq!(r.audio(), 4);
    let lines = [("what time", false), ("what time is it", false), ("what time is it", true)];
    assert_eq!(r.transcripts(), lines.map(|(text, end)| (Role::User, text.to_owned(), end)));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn mute_closes_the_mic_and_sleep_starts_the_wake_listener() {
    let r = Rig::new().config("wake_word_enabled", json!(true)).start().await;
    assert_eq!((r.session.state(), r.wake.calls()), (State::Sleeping, vec!["start"]));
    r.mic.feed(0.9, 1);
    r.settle().await;
    assert_eq!((r.wake.calls(), r.sent()), (vec!["start", "feed"], vec![]));
    r.wake.hear();
    r.settle().await;
    assert!(r.session.is_awake() && r.wake.calls().last() == Some(&"stop"));
    r.publish(Event::SetMuted { muted: true }).await;
    assert_eq!(r.last(EventKind::MicMuted), Some(Event::MicMuted { muted: true }));
    assert!(!r.mic.is_on() && r.session.state() == State::Muted);
    r.publish(Event::SetMuted { muted: false }).await;
    assert!(r.mic.is_on());
    r.publish(Event::ToggleAwake).await;
    assert_eq!((r.session.state(), r.wake.calls().last()), (State::Sleeping, Some(&"start")));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn push_to_talk_wakes_and_opens_the_gate() {
    let r = Rig::new().config("push_to_talk_enabled", json!(true)).start().await;
    r.mic.feed(0.9, 2);
    r.settle().await;
    assert_eq!(r.sent(), []);
    r.publish(Event::PttHeld { down: true }).await;
    r.mic.feed(0.9, 2);
    r.publish(Event::PttHeld { down: false }).await;
    r.mic.feed(0.9, 2);
    r.settle().await;
    assert_eq!((r.audio(), r.sent().len(), r.sent().last()), (2, 3, Some(&ClientMsg::AudioEnd)));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn an_attached_file_is_user_input_and_reaches_the_tools() {
    let r = Rig::new()
        .tool("peek", |t| t, |_, c| Ok(format!("{:?}", c.attached_file.is_some()).into()))
        .start()
        .await;
    let path = r.dir.join("notes.PDF");
    std::fs::write(&path, "12345").unwrap();
    let path = path.display().to_string();
    r.publish(Event::FileAttached { path: path.clone() }).await;
    let text = format!(
        "[FILE_UPLOADED] path={path} | name=notes.PDF | type=pdf | size=5 bytes | \
         Briefly tell the user you have the file and ask what to do with it."
    );
    assert_eq!(r.texts(), [text]);
    assert_eq!(r.transcripts(), [(Role::User, "Attached notes.PDF".into(), true)]);
    r.push([calls(&[("1", "peek")])]).await;
    assert_eq!(r.replies(), [("1".into(), "true".into(), None)]);
    r.finish();
}

// ---- tools ----
#[tokio::test(start_paused = true)]
async fn rule4_replies_in_arrival_order_and_a_cancelled_call_is_never_answered() {
    let hold = |_: &alfred_core::Args, c: &alfred_core::ToolCtx| {
        c.services.ext::<rig::Hold>()?.wait();
        Ok("slow done".into())
    };
    let r = Rig::new()
        .tool("slow", |t| t, hold)
        .tool("gone", |t| t, hold)
        .tool("fast", |t| t, |_, _| Ok("fast done".into()))
        .start()
        .await;
    r.link.push([
        Ok(calls(&[("1", "slow"), ("2", "fast"), ("3", "gone")])),
        Ok(Ev::ToolCancel(vec!["3".into()])),
    ]);
    r.yields().await;
    assert_eq!((r.replies().len(), r.session.state()), (0, State::Thinking));
    r.hold.open();
    r.settle().await;
    assert_eq!(r.replies(), [("1".into(), "slow done".into(), None), ("2".into(), "fast done".into(), None)]);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_tool_over_its_time_is_answered_and_its_result_told_later() {
    let r = Rig::new()
        .tool(
            "build",
            |t| t.timeout(0.2).scheduling(Scheduling::WhenIdle),
            |_, c| {
                c.services.ext::<rig::Hold>()?.wait();
                Ok("Build finished.".into())
            },
        )
        .start()
        .await;
    r.link.push([Ok(calls(&[("1", "build")]))]);
    r.yields().await;
    tokio::time::sleep(std::time::Duration::from_millis(210)).await;
    r.yields().await;
    let still = "Still working on build. I will tell you when it is done.";
    assert_eq!(r.replies(), [("1".into(), still.into(), Some("WHEN_IDLE"))]);
    r.hold.open();
    r.settle().await;
    assert!(r.texts().is_empty()); // the model is still in its turn
    r.reply([Ev::Audio(pcm())]).await;
    assert_eq!(r.texts(), [rig::late("build: Build finished.")]);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn rule5_the_image_follows_its_response_and_quiet_holds_prompts() {
    let look = |_: &alfred_core::Args, _: &alfred_core::ToolCtx| {
        Ok(ToolResult {
            text: "[VISION_ACTIVE]".into(),
            image: Some(vec![7]),
            image_note: "[IMAGE SOURCE: SCREEN CAPTURE]".into(),
            quiet_s: 1.0,
            ..Default::default()
        })
    };
    let r = Rig::new().tool("look", |t| t.scheduling(Scheduling::WhenIdle), look).start().await;
    r.push([calls(&[("1", "look")])]).await;
    assert_eq!(r.replies(), [("1".into(), "[VISION_ACTIVE]".into(), Some("WHEN_IDLE"))]);
    let image = ClientMsg::Image { jpeg: vec![7], note: "[IMAGE SOURCE: SCREEN CAPTURE]".into() };
    assert_eq!(r.sent()[1..], [image]);
    r.reply([Ev::Audio(pcm())]).await;
    r.session.say(Prompt::announce("later"));
    r.advance(0.5).await;
    assert!(r.texts().is_empty());
    r.advance(0.6).await;
    assert_eq!(r.texts(), [announce("later")]);
    r.session.hold_prompts(5.0);
    r.reply([Ev::Audio(pcm())]).await;
    r.session.say(Prompt::announce("held"));
    r.advance(4.0).await;
    assert_eq!(r.texts().len(), 1);
    r.advance(1.0).await;
    assert_eq!(r.texts().len(), 2);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn rule5_then_sleep_runs_after_the_reply_was_spoken() {
    let bye = |_: &alfred_core::Args, _: &alfred_core::ToolCtx| {
        Ok(ToolResult { text: "Going to sleep.".into(), then: Then::Sleep, ..Default::default() })
    };
    let r = Rig::new().tool("go_to_sleep", |t| t, bye).start().await;
    for _ in 0..2 {
        r.push([Ev::InputText("hello".into())]).await;
        r.reply([Ev::OutputText("Hello.".into()), Ev::Audio(pcm())]).await;
    }
    r.push([calls(&[("1", "go_to_sleep")]), Ev::Audio(pcm())]).await;
    assert!(r.session.is_awake());
    r.push([Ev::TurnDone]).await;
    assert!(r.session.is_awake()); // still speaking the goodbye
    r.speaker.drain();
    r.settle().await;
    assert!(!r.session.is_awake() && r.states().last() == Some(&State::Sleeping));
    assert_eq!(*r.memory.0.lock(), ["User: hello\nAlfred: Hello.\nUser: hello\nAlfred: Hello."]);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_tool_call_during_an_app_prompt_is_refused() {
    let r = Rig::new().tool("daily_brief", |t| t, |_, _| panic!("it ran")).start().await;
    r.session.say(Prompt::announce("reminder"));
    r.settle().await;
    r.push([calls(&[("1", "daily_brief")])]).await;
    let replies = r.replies();
    assert!(replies.len() == 1 && replies[0].1.starts_with("[ALREADY_DONE] No tool"));
    assert_eq!(replies[0].2, Some("SILENT"));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_tool_loop_causes_exactly_one_fresh_reconnect() {
    let r = Rig::new().tool("daily_brief", |t| t.once_per_request(), |_, _| Ok("Rain.".into())).start().await;
    r.push([Ev::Resumable("h1".into())]).await;
    for id in ["0", "1", "2", "3"] {
        r.push([calls(&[(id, "daily_brief")])]).await; // one real run, then three repeats
    }
    r.advance(1.0).await;
    assert_eq!((r.replies().len(), r.handles()), (4, vec![None, None]));
    assert_eq!(r.session.state(), State::Idle);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_routine_runs_its_steps_through_one_loop_guard() {
    let call = |c: &alfred_core::ToolCtx, name: &str| match &c.call_tool {
        Some(run) => run(name, Default::default()),
        None => "no call_tool".into(),
    };
    let r = Rig::new()
        .tool("echo", |t| t, |_, _| Ok("hi".into()))
        .tool("again", |t| t.repeat(99), move |_, c| Ok(call(c, "again").into()))
        .tool(
            "routine",
            |t| t.repeat(2),
            move |_, c| Ok([call(c, "echo"), call(c, "echo"), call(c, "nope")].join(" / ").into()),
        )
        .start()
        .await;
    r.push([calls(&[("1", "routine"), ("2", "routine"), ("3", "again")])]).await;
    let texts: Vec<String> = r.replies().into_iter().map(|x| x.1).collect();
    let once = "hi / [ALREADY_DONE] echo already ran for this request. Result: hi / Unknown tool: nope";
    assert_eq!(texts[..2], [once, once]); // a fresh guard per top-level call
    assert!(texts[2].contains("Too many tool calls")); // recursion is capped
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_scheduled_job_may_repeat_the_calls_of_the_last_one() {
    let r = Rig::new().tool("echo", |t| t, |_, _| Ok("hi".into())).start().await;
    for id in ["1", "2"] {
        r.session.say(Prompt::tagged("SCHEDULED_JOB", "Scheduled job: news").tools_allowed());
        r.settle().await;
        r.push([calls(&[(id, "echo")])]).await;
        r.reply([Ev::Audio(pcm())]).await;
        r.advance(5.0).await;
    }
    let texts: Vec<String> = r.replies().into_iter().map(|x| x.1).collect();
    assert_eq!(texts, ["hi", "hi"]);
    r.finish();
}

// ---- connection ----
#[tokio::test(start_paused = true)]
async fn rule6_a_network_loss_keeps_the_handle_and_the_devices() {
    let r = Rig::new().start().await;
    r.push([Ev::Resumable("h1".into())]).await;
    for _ in 0..3 {
        r.link.close(Some(1006), "connection reset by peer");
        r.settle().await;
        let status = r.last(EventKind::LinkStatus);
        assert!(
            matches!(status, Some(Event::LinkStatus { link: Link::Offline, retry_in_s, .. }) if retry_in_s > 0.0)
        );
        assert_eq!(r.session.state(), State::Offline);
        r.advance(r.t.backoff_cap_s).await;
    }
    let h1 = || Some("h1".to_owned());
    assert_eq!(r.handles(), [None, h1(), h1(), h1()]);
    assert_eq!((r.mic.count("open"), r.speaker.count("open")), (1, 1));
    assert_eq!(r.session.state(), State::Idle);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_rejected_handle_is_dropped() {
    let r = Rig::new().start().await;
    r.push([Ev::Resumable("h1".into())]).await;
    r.link.close(Some(1008), "session handle not found");
    r.settle().await;
    r.advance(0.1).await;
    assert_eq!(r.handles(), [None, None]);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_rejected_key_asks_for_setup_and_stops() {
    let r = Rig::new().start().await;
    r.link.close(Some(1007), "API key not valid. Please pass a valid API key.");
    r.settle().await;
    let asked = Event::NeedsSetup { reason: "invalid_key".into() };
    assert_eq!(r.last(EventKind::NeedsSetup), Some(asked));
    r.publish(Event::RetryRequested).await;
    r.advance(600.0).await;
    assert_eq!(r.handles().len(), 1); // no hammering
    r.publish(Event::ApiKeySaved).await;
    assert_eq!((r.handles().len(), r.session.state()), (2, State::Idle));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn no_connect_without_a_key() {
    let r = Rig::new().config("gemini_api_key", json!("")).start().await;
    let asked = Event::NeedsSetup { reason: "missing_key".into() };
    assert_eq!(r.last(EventKind::NeedsSetup), Some(asked));
    r.advance(600.0).await;
    assert_eq!((r.handles().len(), r.session.state()), (0, State::Offline));
    assert_eq!(r.mic.count("open"), 1); // devices do not wait for the key
    r.core.config.set("gemini_api_key", "fresh-key".into()).unwrap();
    r.publish(Event::ApiKeySaved).await;
    assert_eq!(r.link.state().setups[0].api_key, "fresh-key");
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn the_setup_carries_the_settings_and_a_rejection_lowers_the_tier() {
    let r = Rig::new()
        .config("voice_name", json!("Kore"))
        .config("thinking_enabled", json!(true))
        .tool("echo", |t| t, |_, _| Ok("hi".into()))
        .start()
        .await;
    r.link.close(Some(1007), "Request contains an invalid argument.");
    r.settle().await;
    r.advance(5.0).await;
    let s = r.link.state();
    let (first, second) = (&s.setups[0], &s.setups[1]);
    assert_eq!((first.voice.as_str(), first.thinking, first.tier), ("Kore", true, 0));
    assert_eq!(first.system_prompt, "system prompt without ");
    assert_eq!((first.tools[0]["name"].as_str(), second.tier), (Some("echo"), 1));
    drop(s);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn connecting_has_a_time_limit_and_text_typed_meanwhile_is_kept() {
    let r = Rig::new();
    r.link.state().hang = true;
    let r = r.launch().await;
    r.session.send_user_text("hello", "ui");
    r.yields().await;
    while r.handles().is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(1)); // the setup is built on a thread
        r.yields().await;
    }
    assert_eq!(r.session.state(), State::Initialising);
    r.link.state().hang = false;
    tokio::time::sleep(std::time::Duration::from_secs_f64(r.t.connect_timeout_s + 0.1)).await;
    r.settle().await;
    assert_eq!((r.handles().len(), r.texts()), (2, vec!["hello".to_owned()]));
    assert_eq!(r.session.state(), State::Listening);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn go_away_reconnects_with_the_handle_after_the_turn() {
    let r = Rig::new().start().await;
    r.push([Ev::Resumable("h1".into()), Ev::Audio(pcm()), Ev::GoAway { time_left_s: 30.0 }]).await;
    assert_eq!(r.handles().len(), 1); // the reply is finished first
    r.push([Ev::TurnDone]).await;
    r.speaker.drain();
    r.settle().await;
    assert_eq!(r.handles(), [None, Some("h1".into())]);
    // it does not wait longer than the server does
    r.push([Ev::OutputText("a long".into()), Ev::GoAway { time_left_s: 1.1 }]).await;
    assert_eq!(r.handles().len(), 2);
    r.advance(0.15).await;
    assert_eq!(r.handles().len(), 3);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn settings_reconnect_once_and_a_device_change_never_does() {
    let r = Rig::new().start().await;
    let changed = |keys: &[&str]| Event::ConfigChanged { keys: keys.iter().map(|k| k.to_string()).collect() };
    r.push([Ev::Resumable("h1".into())]).await;
    r.publish(changed(&["input_device", "output_device"])).await;
    assert_eq!((r.mic.count("reopen"), r.speaker.count("reopen"), r.handles().len()), (1, 1, 1));
    r.publish(changed(&["thinking_enabled", "user_name"])).await;
    assert_eq!(r.handles(), [None, Some("h1".into())]);
    r.push([Ev::Resumable("h2".into())]).await;
    r.publish(changed(&["voice_name"])).await;
    assert_eq!(r.handles()[2..], [None]); // the old voice lives in the handle
    r.publish(changed(&["gmail_app_password"])).await;
    assert_eq!(r.handles().len(), 4, "its tool is declared from now on");
    r.session.clear_chat();
    r.settle().await;
    assert_eq!((r.handles().len(), r.last(EventKind::ChatCleared)), (5, Some(Event::ChatCleared)));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_fresh_start_asked_for_while_connecting_does_not_resume_the_old_chat() {
    let r = Rig::new().start().await;
    r.push([Ev::Resumable("h1".into())]).await;
    r.link.state().hang = true;
    r.link.close(Some(1001), "going away");
    r.yields().await;
    while r.handles().len() < 2 {
        std::thread::sleep(std::time::Duration::from_millis(1)); // the setup is built on a thread
        r.yields().await;
    }
    r.link.state().hang = false;
    r.session.clear_chat();
    r.yields().await;
    r.settle().await;
    assert_eq!(r.handles(), [None, Some("h1".into()), None]);
    r.finish();
}

// ---- idle, keepalive, sleep ----
#[tokio::test(start_paused = true)]
async fn rule7_ten_idle_minutes_send_only_keepalives() {
    let r = Rig::new().tunables(Tunables::default()).start().await;
    r.advance(600.0).await;
    let sent = r.sent();
    assert!((56..=60).contains(&sent.len()), "{}", sent.len());
    for pair in sent.chunks(2) {
        assert_eq!(pair, [ClientMsg::Audio(vec![0; 1600]), ClientMsg::AudioEnd]);
    }
    assert_eq!((r.handles().len(), r.workers.spawned()), (1, 1)); // one look at the start for kept talks
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn the_keepalive_is_never_sent_in_a_model_turn() {
    let r = Rig::new().tunables(Tunables { keepalive_s: 0.01, ..Tunables::fast() }).start().await;
    r.push([Ev::Audio(pcm())]).await;
    r.advance(0.03).await;
    assert_eq!(r.sent(), []);
    r.reply([Ev::Audio(pcm())]).await;
    r.advance(0.02).await;
    assert!(r.audio() > 0);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn the_keepalive_waits_for_the_end_of_a_stopped_reply() {
    let r = Rig::new().tunables(Tunables { keepalive_s: 0.05, ..Tunables::fast() }).start().await;
    r.push([Ev::Audio(pcm())]).await;
    r.publish(Event::Interrupt).await;
    r.advance(0.12).await;
    assert_eq!(r.sent(), []);
    r.push([Ev::TurnDone]).await;
    r.advance(0.06).await;
    assert!(r.audio() > 0);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn rule10_ten_minutes_asleep_close_the_link_and_typed_text_resumes() {
    let t = Tunables { asleep_close_s: 600.0, ..Tunables::fast() };
    let r = Rig::new().config("wake_word_enabled", json!(true)).tunables(t).start().await;
    r.push([Ev::Resumable("h1".into())]).await;
    r.advance(100.0).await;
    assert!(r.link.connected()); // booting asleep is not ten minutes of sleep
    r.publish(Event::ToggleAwake).await;
    r.advance(r.t.wake_holdoff_s + r.t.auto_sleep_s).await;
    assert_eq!(r.states().last(), Some(&State::Sleeping)); // quiet with the wake word on
    r.mic.feed(0.9, 3);
    r.advance(300.0).await;
    assert!(r.link.connected() && r.audio() > 0);
    let silence = ClientMsg::Audio(vec![0; 1600]);
    assert!(r.sent().iter().all(|m| *m == silence || *m == ClientMsg::AudioEnd)); // never the mic
    r.advance(400.0).await;
    assert!(!r.link.connected() && r.handles().len() == 1);
    r.session.send_user_text("are you there", "phone");
    r.settle().await;
    assert_eq!(r.handles(), [None, Some("h1".into())]);
    assert!(r.session.is_awake() && r.texts() == ["are you there"]);
    r.finish();
}

// ---- publishing, ducking, shutdown ----
#[tokio::test(start_paused = true)]
async fn rule8_states_link_status_and_ducking() {
    let r = Rig::new().start().await;
    assert_eq!(r.states(), [State::Offline, State::Initialising, State::Idle]);
    let links: Vec<Link> = (r.seen(EventKind::LinkStatus).into_iter())
        .filter_map(|e| if let Event::LinkStatus { link, .. } = e { Some(link) } else { None })
        .collect();
    assert_eq!(links, [Link::Connecting, Link::Online]);
    let text = |t: &str| Ev::OutputText(t.into());
    r.push([text("Good"), Ev::Audio(pcm()), Ev::Audio(pcm()), text(" morning.")]).await;
    assert_eq!(r.states()[3..], [State::Thinking, State::Speaking]);
    assert_eq!(r.ducker.calls(), ["duck"]);
    r.reply([Ev::Audio(pcm())]).await;
    assert_eq!(r.states().last(), Some(&State::Idle));
    assert_eq!(r.ducker.calls(), ["duck", "restore"]);
    let lines = [("Good", false), ("Good morning.", false), ("Good morning.", true)];
    assert_eq!(r.transcripts(), lines.map(|(text, end)| (Role::Alfred, text.to_owned(), end)));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn shutdown_says_goodbye_keeps_the_talk_and_asks_no_model() {
    let r = Rig::new().start().await;
    for _ in 0..2 {
        r.push([Ev::InputText("tea please".into())]).await;
        r.reply([Ev::OutputText("Certainly.".into()), Ev::Audio(pcm())]).await;
    }
    r.publish(Event::ShuttingDown).await;
    assert!(r.texts()[0].starts_with(&announce("Goodbye. You are shutting down now.")));
    assert!(!r.ended());
    r.push([Ev::Audio(pcm()), Ev::TurnDone]).await;
    assert!(!r.ended());
    r.speaker.drain();
    r.settle().await;
    assert!(r.ended() && !r.mic.is_on());
    let said = "User: tea please\nAlfred: Certainly.";
    assert_eq!(*r.memory.0.lock(), [format!("{said}\n{said}")]);
    assert!(r.llm.asked.lock().is_empty());
    assert_eq!(r.seen(EventKind::QuitRequested), []);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn the_second_goodbye_is_the_kept_sound_of_the_first() {
    let kept = |r: &Rig| {
        let files = std::fs::read_dir(r.core.paths.home_root().join("goodbye"));
        files.map(|f| f.map(|f| f.unwrap().path()).collect::<Vec<_>>()).unwrap_or_default()
    };
    let r = Rig::new().start().await;
    r.publish(Event::ShuttingDown).await;
    r.push([Ev::Audio(pcm()), Ev::InputText("wait".into()), Ev::Audio(pcm()), Ev::TurnDone]).await;
    assert!(kept(&r).is_empty(), "the user spoke: that was no goodbye");
    r.finish();

    let r = Rig::new().start().await;
    r.publish(Event::ShuttingDown).await;
    r.push([Ev::Audio(pcm()), Ev::Audio(pcm()), Ev::TurnDone]).await;
    let file = kept(&r).pop().unwrap();
    let sound = std::fs::read(&file).unwrap();
    assert_eq!(sound.len(), 2 * 2 * pcm().len());
    assert!(r.texts()[0].contains("a short goodbye in English, without the time of day"));
    r.finish();

    // automatic: the language spoken today may not be the one of the next time
    let r = Rig::new().config("language", json!("")).start().await;
    r.publish(Event::ShuttingDown).await;
    r.push([Ev::Audio(pcm()), Ev::TurnDone]).await;
    assert!(kept(&r).is_empty());
    r.finish();

    let r = Rig::new().start().await;
    let here = r.core.paths.home_root().join("goodbye").join(file.file_name().unwrap());
    std::fs::create_dir_all(here.parent().unwrap()).unwrap();
    std::fs::write(&here, sound).unwrap();
    r.publish(Event::ShuttingDown).await;
    assert!(r.texts().is_empty() && !r.ended());
    assert_eq!(r.speaker.count("play"), 1);
    r.speaker.drain();
    r.settle().await;
    assert!(r.ended());
    r.finish();

    // the server is still in a reply that the user stopped: the sound could not be played
    let r = Rig::new().start().await;
    std::fs::create_dir_all(r.core.paths.home_root().join("goodbye")).unwrap();
    std::fs::write(r.core.paths.home_root().join("goodbye").join(file.file_name().unwrap()), [1, 0]).unwrap();
    r.push([Ev::Audio(pcm())]).await;
    r.session.interrupt();
    r.settle().await;
    r.publish(Event::ShuttingDown).await;
    assert_eq!((r.speaker.count("play"), r.seen(EventKind::Toast)), (1, vec![]));
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_goodbye_the_model_never_says_has_a_limit() {
    let r = Rig::new().start().await;
    r.publish(Event::ShuttingDown).await;
    assert!(r.texts().len() == 1 && !r.ended());
    r.advance(r.t.goodbye_start_s).await;
    assert!(r.ended());
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn shutdown_works_without_a_link() {
    let r = Rig::new().config("gemini_api_key", json!("")).start().await;
    r.publish(Event::ShuttingDown).await;
    assert!(r.ended());
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn then_shutdown_skips_the_goodbye_and_asks_the_app_to_quit() {
    let bye = |_: &alfred_core::Args, _: &alfred_core::ToolCtx| {
        Ok(ToolResult { text: "Goodbye.".into(), then: Then::Shutdown, ..Default::default() })
    };
    let r = Rig::new().tool("shutdown_alfred", |t| t, bye).start().await;
    r.push([calls(&[("1", "shutdown_alfred")])]).await;
    r.reply([Ev::Audio(pcm())]).await;
    assert!(r.ended() && r.texts().is_empty());
    assert_eq!(r.seen(EventKind::QuitRequested).len(), 1);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn typed_text_works_without_any_device() {
    let r = Rig::new().bare().start().await;
    r.session.send_user_text("hello", "ui");
    r.settle().await;
    assert_eq!(r.texts(), ["hello"]);
    r.push([Ev::Audio(pcm()), Ev::OutputText("Hi.".into()), Ev::TurnDone]).await;
    assert_eq!(r.session.state(), State::Idle);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn without_a_wake_listener_he_stays_awake() {
    let r = Rig::new().config("wake_word_enabled", json!(true)).bare().start().await;
    r.publish(Event::ConfigChanged { keys: vec!["wake_word_enabled".into()] }).await;
    r.advance(r.t.wake_holdoff_s + r.t.auto_sleep_s).await;
    assert_eq!(r.session.state(), State::Idle);
    r.finish();
}

#[tokio::test(start_paused = true)]
async fn a_key_removed_while_connecting_shows_offline() {
    let r = Rig::new();
    r.link.state().hang = true;
    let r = r.launch().await;
    r.yields().await;
    assert_eq!(r.session.state(), State::Initialising);
    r.core.config.set("gemini_api_key", json!("")).unwrap();
    r.core.bus.publish(Event::ApiKeySaved);
    r.yields().await;
    assert_eq!(r.session.state(), State::Offline);
    r.finish();
}
