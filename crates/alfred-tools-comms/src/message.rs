//! send_message.
use std::sync::Arc;

use alfred_core::platform::Platform;
use alfred_core::time::Clock;
use alfred_core::tool::{Args, Cancel, Tool, ToolCtx, string};
use alfred_core::{Registry, Res, bail};

const APPS: [(&str, &[&str]); 6] = [
    ("WhatsApp", &["whatsapp", "wp", "wapp"]),
    ("Telegram", &["telegram", "tg"]),
    ("Instagram", &["instagram", "ig", "insta"]),
    ("Signal", &["signal"]),
    ("Discord", &["discord"]),
    ("Messenger", &["messenger", "facebook", "fb"]),
];
/// Browser-only; the legacy app clicked blind by tab order.
const NO_DESKTOP: [&str; 2] = ["Instagram", "Messenger"];
const SUPPORTED: &str = "WhatsApp, Telegram, Signal or Discord";
/// One beat between keystrokes.
const STEP_S: f64 = 0.6;
/// How long the app may take to come to the front.
const LAUNCH_S: f64 = 8.0;

pub fn app_for(platform: &str) -> Option<&'static str> {
    let key = platform.to_lowercase();
    let tokens: Vec<&str> = key.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    // two-letter aliases must be whole words: "ig" is inside "signal"
    let has = |n: &&str| if n.len() <= 2 { tokens.contains(n) } else { key.contains(n) };
    APPS.iter().find(|(_, names)| names.iter().any(has)).map(|(app, _)| *app)
}

/// True for the app's own name, or when the system cannot say which app is in front. Not on Linux: there it
/// may never be able to say, and the keys would go to any window.
fn is_app(front: &str, app: &str, linux: bool) -> bool {
    (front.is_empty() && !linux) || front.to_lowercase().contains(&app.to_lowercase())
}

/// Waits for the app to come to the front.
fn in_front(platform: &dyn Platform, clock: &dyn Clock, app: &'static str) -> bool {
    let linux = platform.name() == "linux";
    let ours = move |name: &str| is_app(name, app, linux);
    if ours(&platform.frontmost().0) {
        return true;
    }
    let came = Cancel::default();
    let flag = came.clone();
    let _watch = platform.on_frontmost_changed(Arc::new(move |name, _| {
        if ours(name) {
            flag.set();
        }
    }));
    clock.wait(LAUNCH_S, &came) || ours(&platform.frontmost().0)
}

pub fn type_and_send(
    platform: &dyn Platform,
    clock: &dyn Clock,
    app: &'static str,
    receiver: &str,
    text: &str,
) -> Res<String> {
    if platform.open_app(app).is_err() {
        return Ok(format!("I could not open {app}, so nothing was sent."));
    }
    if !in_front(platform, clock, app) {
        return Ok(format!("{app} did not come to the front, so nothing was sent."));
    }
    let find = || platform.hotkey(&["mod", if app == "Discord" { "k" } else { "f" }]); // find a chat
    let name = || platform.paste_text(receiver);
    let enter = || platform.press("enter");
    let body = || platform.paste_text(text);
    // (beats to wait, keystroke). The wait after the name is also longer than paste_text's own
    // clipboard restore, so the second paste saves the user's clipboard and not the contact name.
    let steps: [(f64, &dyn Fn() -> Res<()>); 5] =
        [(2.0, &find), (1.0, &name), (2.0, &enter), (2.0, &body), (1.0, &enter)];
    for (beats, act) in steps {
        clock.wait(STEP_S * beats, &Cancel::default());
        // The user may have clicked elsewhere: never type into another app.
        if !is_app(&platform.frontmost().0, app, platform.name() == "linux") {
            return Ok(format!("{app} lost focus, so I stopped. The message was not sent."));
        }
        act()?;
    }
    Ok(format!("I typed the message to {receiver} in {app}; please check that it went to the right chat."))
}

fn send_message(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let (receiver, text) = (args.str("receiver"), args.str("message_text"));
    let Some(app) = app_for(&args.str_or("platform", "whatsapp")) else {
        return Ok(format!("I can only send through {SUPPORTED}."));
    };
    if NO_DESKTOP.contains(&app) {
        return Ok(format!("I cannot send {app} messages. I can send through {SUPPORTED}."));
    }
    if receiver.is_empty() || text.is_empty() {
        bail!("I need a contact and a message.");
    }
    ctx.may_act()?;
    if ctx.platform.name() == "linux" && ctx.platform.frontmost().0.is_empty() {
        bail!(
            "I cannot see which app is in front here, so I cannot type a message safely. Nothing was sent."
        );
    }
    let later = ctx.clone();
    Ok(ctx.confirm(
        "send_message",
        &format!("Send {app} message to {receiver}"),
        &format!("{app} to {receiver}:\n\n{text}"),
        move || {
            later.may_act()?; // it may have been switched on since
            type_and_send(&*later.platform, &*later.core.clock, app, &receiver, &text)
        },
    ))
}

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "send_message",
            "Sends a text message to a contact through the WhatsApp, Telegram, Signal or Discord \
             desktop app. Use for 'text Mum on WhatsApp that I am on my way'. The message is sent \
             only after the user presses Yes on screen.",
            send_message,
        )
        .param("receiver", string("The contact's name as it appears in the app."))
        .param("message_text", string("The message to send."))
        .param("platform", string("WhatsApp | Telegram | Signal | Discord"))
        .required(&["receiver", "message_text", "platform"]),
    );
}
