//! The one function that sends to the link. It asks `TurnState::may_send` first.
use std::time::Duration;

use alfred_core::link::ClientMsg;
use tokio::sync::mpsc::Sender;
use tokio::sync::mpsc::error::SendTimeoutError;

use crate::state::{SendKind, TurnState};

/// A socket that takes nothing for this long is dead.
const STALL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    Yes,
    /// Not allowed now, or the link is gone (its reason arrives on the receive side).
    No,
    Stalled,
}

#[derive(Default)]
pub struct Out {
    link: Option<Sender<ClientMsg>>,
    /// When something was last sent, for the keepalive.
    pub last_send: f64,
}
impl Out {
    pub fn open(&mut self, link: Sender<ClientMsg>, now: f64) {
        self.link = Some(link);
        self.last_send = now;
    }
    pub fn close(&mut self) {
        if let Some(link) = self.link.take() {
            let _ = link.try_send(ClientMsg::Close); // dropping the sender says the same
        }
    }
    pub async fn send(
        &mut self,
        turn: &TurnState,
        now: f64,
        kind: SendKind,
        msgs: impl IntoIterator<Item = ClientMsg>,
    ) -> Sent {
        let Some(link) = self.link.as_ref().filter(|_| turn.may_send(kind, now)) else { return Sent::No };
        let msgs: Vec<ClientMsg> = msgs.into_iter().collect(); // the caller's iterator may not be Send
        for msg in msgs {
            match link.send_timeout(msg, STALL).await {
                Ok(()) => {}
                Err(SendTimeoutError::Closed(_)) => return Sent::No,
                Err(SendTimeoutError::Timeout(_)) => return Sent::Stalled,
            }
        }
        self.last_send = now;
        Sent::Yes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::Tunables;

    #[tokio::test(start_paused = true)]
    async fn asks_first_and_notices_a_dead_or_stalled_link() {
        let mut turn = TurnState::new(Tunables::default(), false);
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let mut out = Out::default();
        let text = || [ClientMsg::Text("hi".into())];
        assert_eq!(out.send(&turn, 1.0, SendKind::UserText, text()).await, Sent::No); // no link
        out.open(tx, 1.0);
        assert_eq!(out.send(&turn, 1.0, SendKind::UserText, text()).await, Sent::No); // not online
        turn.on_connected(1.0);
        assert_eq!(out.send(&turn, 2.0, SendKind::AppPrompt, text()).await, Sent::Yes);
        assert_eq!(out.last_send, 2.0);
        turn.on_model_text(3.0);
        for kind in [SendKind::AppPrompt, SendKind::MicAudio, SendKind::Keepalive, SendKind::Image] {
            assert_eq!(out.send(&turn, 3.0, kind, text()).await, Sent::No);
        }
        assert_eq!(out.send(&turn, 3.0, SendKind::UserText, text()).await, Sent::Stalled);
        assert_eq!(rx.recv().await, text().into_iter().next());
        drop(rx);
        assert_eq!(out.send(&turn, 3.0, SendKind::UserText, text()).await, Sent::No);
        assert_eq!(out.last_send, 2.0);
    }
}
