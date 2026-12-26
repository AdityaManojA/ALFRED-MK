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

/// True when the app is frontmost, or the system cannot say which app is.
fn in_front(platform: &dyn Platform, clock: &dyn Clock, app: &'static str) -> bool {
    let ours = move |name: &str| name.is_empty() || name.to_lowercase().contains(&app.to_lowercase());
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

fn type_and_send(
    platform: &dyn Platform,
    clock: &dyn Clock,
    app: &'static str,
    receiver: &str,
    text: &str,
) -> Res<String> {
    let pause = |steps: f64| clock.wait(STEP_S * steps, &Cancel::default());
    if platform.open_app(app).is_err() {
        return Ok(format!("I could not open {app}, so nothing was sent."));
    }
    if !in_front(platform, clock, app) {
        return Ok(format!("{app} did not come to the front, so nothing was sent."));
    }
    pause(2.0);
    platform.hotkey(&["mod", if app == "Discord" { "k" } else { "f" }])?; // find a chat
    pause(1.0);
    platform.paste_text(receiver)?;
    // Also longer than paste_text's own clipboard restore, so the second paste saves the
    // user's clipboard and not the contact name.
    pause(2.0);
    platform.press("enter")?;
    pause(2.0);
    platform.paste_text(text)?;
    pause(1.0);
    platform.press("enter")?;
    Ok(format!("Message sent to {receiver} on {app}. It went to the first chat {app} found for that name."))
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
    let (platform, clock) = (ctx.platform.clone(), ctx.core.clock.clone());
    let shown: String = text.chars().take(600).collect();
    Ok(ctx.confirm(
        "send_message",
        &format!("Send {app} message to {receiver}"),
        &format!("{app} to {receiver}:\n\n{shown}"),
        move || type_and_send(&*platform, &*clock, app, &receiver, &text),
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
