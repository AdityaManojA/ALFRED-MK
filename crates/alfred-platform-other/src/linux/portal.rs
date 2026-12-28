//! Keys, clicks and the wheel on Wayland, through the RemoteDesktop portal. The desktop asks the user once; the
//! token it gives then opens the later sessions without a question.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alfred_core::store::{JsonExt, atomic_write_json, read_json};
use alfred_core::tool::Cancel;
use alfred_core::{AlfredError, Res, json};
use serde::Serialize;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Value};
use zbus::{MatchRule, Message};

use super::Act;
use super::bus::{Bus, failed, next};

const DESK: &str = "org.freedesktop.portal.Desktop";
const AT: &str = "/org/freedesktop/portal/desktop";
const FACE: &str = "org.freedesktop.portal.RemoteDesktop";
const KEYBOARD_AND_POINTER: u32 = 1 | 2;
const UNTIL_REVOKED: u32 = 2;
const WAIT: Duration = Duration::from_secs(40);
/// After this long without an answer the question is asked again.
const FORGET: Duration = Duration::from_secs(120);

type Options = HashMap<&'static str, Value<'static>>;

#[derive(Default)]
pub struct Remote {
    asking: Option<Instant>,
    session: Option<Res<OwnedObjectPath>>,
}

fn call<B: Serialize + DynamicType>(c: &Connection, method: &str, body: &B) -> zbus::Result<Message> {
    c.call_method(Some(DESK), AT, Some(FACE), method, body)
}
/// A portal method that answers with a signal, once the user has decided. `token` is its handle_token.
fn request<B: Serialize + DynamicType>(
    c: &Connection,
    method: &str,
    token: &str,
    body: &B,
) -> Res<HashMap<String, OwnedValue>> {
    let me = c.unique_name().map(|n| n.trim_start_matches(':').replace('.', "_")).unwrap_or_default();
    let go = || -> zbus::Result<Option<(u32, HashMap<String, OwnedValue>)>> {
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .interface("org.freedesktop.portal.Request")?
            .member("Response")?
            .path(format!("{AT}/request/{me}/{token}"))?
            .build();
        // before the call: the answer may come at once
        let mut answers = MessageIterator::for_match_rule(rule, c, None)?;
        call(c, method, body)?;
        answers.next().transpose()?.map(|m| m.body().deserialize()).transpose()
    };
    match go().map_err(failed)? {
        Some((0, found)) => Ok(found),
        Some((1, _)) => Err(AlfredError::user("You did not allow me to use the keyboard and the mouse.")),
        _ => Err(failed(format!("{method} was refused"))),
    }
}
fn text(found: &HashMap<String, OwnedValue>, key: &str) -> String {
    found.get(key).and_then(|v| v.downcast_ref::<&str>().ok()).unwrap_or_default().to_owned()
}

impl Bus {
    fn open_session(&self) -> Res<OwnedObjectPath> {
        let c = self.link()?;
        let file = self.core.paths.store_file("remote_desktop");
        let options = |token: &str| Options::from([("handle_token", Value::from(token.to_owned()))]);

        let token = next("create");
        let mut o = options(&token);
        o.insert("session_handle_token", next("session").into());
        let made = request(&c, "CreateSession", &token, &(o,))?;
        let session = OwnedObjectPath::try_from(text(&made, "session_handle")).map_err(failed)?;

        let token = next("select");
        let mut o = options(&token);
        o.insert("types", KEYBOARD_AND_POINTER.into());
        o.insert("persist_mode", UNTIL_REVOKED.into());
        let saved = read_json(&file, json!({}), false).unwrap_or_default();
        if !saved.s("restore_token").is_empty() {
            o.insert("restore_token", saved.s("restore_token").to_owned().into());
        }
        request(&c, "SelectDevices", &token, &(&session, o))?;

        let (token, asked) = (next("start"), Instant::now());
        let done = request(&c, "Start", &token, &(&session, "", options(&token)))?;
        // each token is good for one session
        if let Err(e) = atomic_write_json(&file, &json!({"restore_token": text(&done, "restore_token")}), 2) {
            log::warn!("remote desktop token not saved: {e}");
        }
        if asked.elapsed() > Duration::from_secs(1) {
            // the user answered a dialog: the window behind it needs a moment to get the keyboard back
            self.core.clock.wait(0.5, &Cancel::default());
        }
        Ok(session)
    }
    fn session(self: &Arc<Self>) -> Res<OwnedObjectPath> {
        let mut remote = self.remote.lock();
        if let Some(Ok(open)) = &remote.session {
            return Ok(open.clone());
        }
        if remote.asking.is_none_or(|t| t.elapsed() > FORGET) {
            *remote = Remote { asking: Some(Instant::now()), session: None };
            drop(remote);
            let me = self.clone();
            let ask = move || {
                let got = me.open_session();
                *me.remote.lock() = Remote { asking: None, session: Some(got) };
                me.answered.notify_all();
            };
            self.core.workers.spawn("remote-desktop", Box::new(ask));
            remote = self.remote.lock();
        }
        self.answered.wait_while_for(&mut remote, |r| r.asking.is_some(), WAIT);
        remote.session.clone().unwrap_or_else(|| {
            Err(AlfredError::user(
                "The desktop is asking whether I may use the keyboard and the mouse. Allow it, then ask me again.",
            ))
        })
    }
    pub fn send(self: &Arc<Self>, acts: &[Act]) -> Res<()> {
        let (session, c) = (self.session()?, self.link()?);
        let mut done = Ok(());
        for act in acts {
            // after a failure only what is held down is let go
            if done.is_err() && !matches!(act, Act::Key(_, false) | Act::Button(_, false)) {
                continue;
            }
            let none = Options::new();
            let sent = match *act {
                Act::Key(sym, down) => {
                    call(&c, "NotifyKeyboardKeysym", &(&session, none, sym, u32::from(down)))
                }
                Act::Button(code, down) => {
                    call(&c, "NotifyPointerButton", &(&session, none, code, u32::from(down)))
                }
                Act::Move(dx, dy) => call(&c, "NotifyPointerMotion", &(&session, none, dx, dy)),
                Act::Wheel(dx, dy) => call(&c, "NotifyPointerAxis", &(&session, none, dx, dy)),
            };
            if let Err(e) = sent {
                done = Err(e);
            }
        }
        done.map_err(|e| {
            // ended by the user or by the desktop: the next call opens a new one
            self.remote.lock().session = None;
            log::warn!("remote desktop: {e}");
            AlfredError::user("The desktop ended my use of the keyboard and the mouse. Ask me once more.")
        })
    }
}
