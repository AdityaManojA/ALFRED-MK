//! The live Gemini link as a pair of channels. alfred-gemini implements LinkFactory over a raw
//! WebSocket; alfred-session is its only user and has a scripted one in its tests.
use std::future::Future;
use std::pin::Pin;

use serde_json::{Map, Value};
use tokio::sync::mpsc;

use crate::config::TurnTuning;

pub const LIVE_MODEL: &str = "models/gemini-3.1-flash-live-preview";

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub args: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LinkSetup {
    pub api_key: String,
    pub system_prompt: String,
    pub tools: Vec<Value>,
    pub voice: String,
    pub model: String,
    pub resume_handle: Option<String>,
    pub thinking: bool,
    /// 0 full, 1 no proactive audio, 2 also no tuning and no media resolution
    pub tier: u8,
    pub proactive_audio: bool,
    pub media_resolution: String,
    pub turn_tuning: TurnTuning,
    /// What the user speaks, as a code such as "en": a hint for the transcript.
    pub language: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ServerEvent {
    Audio(Vec<i16>),
    InputText(String),
    OutputText(String),
    ToolCalls(Vec<ToolCall>),
    ToolCancel(Vec<String>),
    Interrupted,
    GenerationDone,
    TurnDone,
    Resumable(String),
    GoAway { time_left_s: f64 },
    Usage { total_tokens: u64 },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClientMsg {
    Audio(Vec<i16>),
    AudioEnd,
    Text(String),
    /// Earlier turns, {"role", "parts"} in Gemini's own form, that the model does not answer.
    History(Vec<Value>),
    /// What the user shows while speaking: part of their turn, asks for no reply by itself.
    Frame(Vec<u8>),
    Image {
        jpeg: Vec<u8>,
        note: String,
    },
    ToolResponse {
        id: String,
        name: String,
        text: String,
        /// `text` says why it was not done.
        failed: bool,
        scheduling: Option<&'static str>,
    },
    Close,
}

/// Why a connection ended or never started. code is None for DNS, TLS and timeouts, so the
/// reconnect policy can tell a network fault from what the server said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkClosed {
    pub code: Option<u16>,
    pub reason: String,
}

pub struct LinkConn {
    /// A failed send means the link is gone; the reason arrives on rx.
    pub tx: mpsc::Sender<ClientMsg>,
    /// Exactly one Err ends the stream, then None.
    pub rx: mpsc::Receiver<Result<ServerEvent, LinkClosed>>,
}

pub type ConnectFuture = Pin<Box<dyn Future<Output = Result<LinkConn, LinkClosed>> + Send>>;
pub trait LinkFactory: Send + Sync {
    /// Resolves after the server's setupComplete. Dropping the future aborts the attempt.
    fn connect(&self, setup: LinkSetup) -> ConnectFuture;
}
