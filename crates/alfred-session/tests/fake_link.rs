//! A scripted LinkFactory that behaves like the server where it matters: text, an image or mic
//! audio between the first model output of a turn and TurnDone/Interrupted is a barge-in, and a
//! tool response for a cancelled, unknown or already answered call is a protocol error. Both are
//! kept in `violations`, and dropping the link with one of them panics.
#![allow(dead_code)] // each test target uses its own part
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use alfred_core::link::*;
use parking_lot::Mutex;
use tokio::sync::{Notify, mpsc};

type Item = Result<ServerEvent, LinkClosed>;

#[derive(Default)]
pub struct State {
    /// In send order, all connections.
    pub sent: Vec<ClientMsg>,
    pub setups: Vec<LinkSetup>,
    /// The next connects fail with these.
    pub fail_connect: VecDeque<LinkClosed>,
    pub violations: Vec<String>,
    /// The next text or sound may cut the model off (the user typed it or talks over him).
    pub allow_barge_in: bool,
    pub connected: bool,
    /// Sound is no speech to it: it never takes it for the user cutting in.
    pub noise: bool,
    /// connect() never answers.
    pub hang: bool,
    generating: bool,
    script: VecDeque<Item>,
    live: HashSet<String>,
    cancelled: HashSet<String>,
}
impl State {
    fn observe(&mut self, item: &ServerEvent) {
        match item {
            ServerEvent::Audio(_) | ServerEvent::OutputText(_) => self.generating = true,
            ServerEvent::ToolCalls(calls) => {
                self.generating = true;
                self.live.extend(calls.iter().map(|c| c.id.clone()));
            }
            ServerEvent::ToolCancel(ids) => self.cancelled.extend(ids.iter().cloned()),
            ServerEvent::TurnDone | ServerEvent::Interrupted => self.generating = false,
            _ => {}
        }
    }
    fn judge(&mut self, msg: ClientMsg) {
        let after_tool = matches!(self.sent.last(), Some(ClientMsg::ToolResponse { .. }));
        let barge = match &msg {
            ClientMsg::Audio(_) if self.noise => false,
            ClientMsg::Audio(_) | ClientMsg::Text(_) | ClientMsg::Frame(_) => self.generating,
            ClientMsg::Image { .. } => self.generating && !after_tool,
            ClientMsg::ToolResponse { id, .. } => {
                if self.cancelled.contains(id) || !self.live.remove(id) {
                    self.violations.push(format!("tool response for dead call {id}"));
                }
                false
            }
            ClientMsg::AudioEnd | ClientMsg::History(_) | ClientMsg::Close => false,
        };
        if barge
            && matches!(msg, ClientMsg::Text(_) | ClientMsg::Audio(_))
            && std::mem::take(&mut self.allow_barge_in)
        {
            self.generating = false;
            self.script.push_front(Ok(ServerEvent::Interrupted)); // what the real server answers
        } else if barge {
            self.violations.push(format!("sent while the model is generating: {msg:?}"));
        }
        self.sent.push(msg);
    }
}

#[derive(Default)]
struct Inner {
    state: Mutex<State>,
    pushed: Notify,
}
#[derive(Default, Clone)]
pub struct FakeLink(Arc<Inner>);

impl Drop for Inner {
    fn drop(&mut self) {
        let bad = &self.state.lock().violations;
        if !bad.is_empty() && !std::thread::panicking() {
            panic!("{bad:?}");
        }
    }
}
impl FakeLink {
    pub fn state(&self) -> parking_lot::MutexGuard<'_, State> {
        self.0.state.lock()
    }
    /// Events the session will receive, one after the other; an Err closes the connection.
    pub fn push(&self, items: impl IntoIterator<Item = Item>) {
        self.state().script.extend(items);
        self.0.pushed.notify_one();
    }
    pub fn close(&self, code: Option<u16>, reason: &str) {
        self.push([Err(LinkClosed { code, reason: reason.into() })]);
    }
    pub fn connected(&self) -> bool {
        self.state().connected
    }
    /// True once the session took everything.
    pub fn idle(&self) -> bool {
        let s = self.state();
        s.script.is_empty() || !s.connected
    }
    /// Panics on anything the server would not have accepted.
    pub fn check(&self) {
        assert_eq!(self.state().violations, Vec::<String>::new());
    }

    async fn serve(self, tx: mpsc::Sender<Item>, mut rx: mpsc::Receiver<ClientMsg>) {
        loop {
            while let Ok(msg) = rx.try_recv() {
                self.state().judge(msg);
            }
            let next = self.state().script.pop_front();
            match next {
                None => tokio::select! {
                    msg = rx.recv() => match msg {
                        Some(msg) => self.state().judge(msg),
                        None => break,
                    },
                    () = self.0.pushed.notified() => {}
                    () = tx.closed() => break,
                },
                Some(Err(closed)) => {
                    self.state().connected = false;
                    let _ = tx.send(Err(closed)).await;
                    return;
                }
                Some(Ok(event)) => {
                    if tx.send(Ok(event.clone())).await.is_err() {
                        break;
                    }
                    // The model "generates" from the moment the session has seen the event.
                    while tx.capacity() == 0 && !tx.is_closed() {
                        tokio::task::yield_now().await;
                    }
                    self.state().observe(&event);
                }
            }
        }
        while let Ok(msg) = rx.try_recv() {
            self.state().judge(msg);
        }
        self.state().connected = false;
    }
}
impl LinkFactory for FakeLink {
    fn connect(&self, setup: LinkSetup) -> ConnectFuture {
        let me = self.clone();
        Box::pin(async move {
            let hang = {
                let mut s = me.state();
                s.setups.push(setup);
                if let Some(closed) = s.fail_connect.pop_front() {
                    return Err(closed);
                }
                s.hang
            };
            if hang {
                std::future::pending::<()>().await;
            }
            {
                let mut s = me.state();
                s.connected = true;
                s.generating = false;
                s.live.clear();
                s.cancelled.clear();
            }
            let (tx, events) = mpsc::channel(1);
            let (msgs, rx) = mpsc::channel(64);
            tokio::spawn(me.serve(tx, rx));
            Ok(LinkConn { tx: msgs, rx: events })
        })
    }
}

mod tests {
    use super::*;
    use alfred_core::config::TurnTuning;

    fn setup() -> LinkSetup {
        let turn_tuning = TurnTuning {
            enabled: false,
            silence_ms: 550,
            prefix_ms: 150,
            end_sensitivity: "high".into(),
            start_sensitivity: "default".into(),
        };
        LinkSetup {
            api_key: "k".into(),
            system_prompt: "p".into(),
            tools: vec![],
            voice: "Charon".into(),
            model: LIVE_MODEL.into(),
            resume_handle: None,
            thinking: false,
            tier: 0,
            proactive_audio: true,
            media_resolution: "medium".into(),
            turn_tuning,
            language: None,
        }
    }
    async fn say(conn: &LinkConn, msg: ClientMsg) {
        conn.tx.send(msg).await.unwrap();
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
    }
    fn answer(id: &str) -> ClientMsg {
        ClientMsg::ToolResponse {
            id: id.into(),
            name: "t".into(),
            text: "ok".into(),
            failed: false,
            scheduling: None,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_fake_catches_barge_ins_and_dead_tool_calls() {
        let link = FakeLink::default();
        link.state().fail_connect.push_back(LinkClosed { code: None, reason: "dns".into() });
        assert!(link.connect(setup()).await.is_err());
        let mut conn = link.connect(setup()).await.unwrap();
        say(&conn, ClientMsg::Text("before the model starts is fine".into())).await;
        let call = |id: &str| ToolCall { id: id.into(), name: "t".into(), args: Default::default() };
        link.push([
            Ok(ServerEvent::ToolCalls(vec![call("a"), call("b")])),
            Ok(ServerEvent::ToolCancel(vec!["b".into()])),
        ]);
        conn.rx.recv().await.unwrap().unwrap();
        conn.rx.recv().await.unwrap().unwrap();
        say(&conn, answer("a")).await;
        let image = || ClientMsg::Image { jpeg: vec![1], note: "n".into() };
        say(&conn, image()).await; // same turn as its response
        link.check();
        for bad in [image(), answer("a"), answer("b"), ClientMsg::Audio(vec![0]), ClientMsg::Text("x".into())]
        {
            link.state().violations.clear();
            say(&conn, bad).await;
            assert_eq!(link.state().violations.len(), 1);
        }
        link.state().violations.clear();
        link.state().allow_barge_in = true;
        say(&conn, ClientMsg::Text("stop".into())).await;
        assert_eq!(conn.rx.recv().await, Some(Ok(ServerEvent::Interrupted)));
        link.check();
        drop(conn);
    }
}
