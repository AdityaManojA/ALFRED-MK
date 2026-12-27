//! The socket: one reader and one writer task per connection.
use std::time::Duration;

use alfred_core::Value;
use alfred_core::link::{
    ClientMsg, ConnectFuture, LinkClosed, LinkConn, LinkFactory, LinkSetup, ServerEvent,
};
use alfred_core::logging::redact;
use alfred_core::net::init_tls;
use alfred_core::text::elide;
use futures_util::{FutureExt, Sink, SinkExt, Stream, StreamExt};
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{Instant, interval_at, sleep, timeout};
use tokio_tungstenite::connect_async_with_config;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
use tokio_tungstenite::tungstenite::{Error, Message};

use crate::wire;

const QUEUE: usize = 64;
/// How long a finished connection may take to say goodbye.
const GRACE: Duration = Duration::from_secs(1);
/// A ping goes out this often, as Python's websockets does. Two rounds without any frame mean the
/// network is gone: TCP alone would take many minutes to notice.
const PING: Duration = Duration::from_secs(20);

type Item = Result<ServerEvent, LinkClosed>;

pub struct GeminiLink {
    rt: Handle,
    limit: Duration,
    ping: Duration,
    /// Instead of Google's address, for tests.
    url: Option<String>,
}
impl GeminiLink {
    pub fn new(rt: Handle, limit: Duration) -> Self {
        Self { rt, limit, ping: PING, url: None }
    }
}
fn address(setup: &LinkSetup) -> String {
    format!(
        "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.{}.GenerativeService.BidiGenerateContent",
        wire::api_version(setup)
    )
}

impl LinkFactory for GeminiLink {
    fn connect(&self, setup: LinkSetup) -> ConnectFuture {
        let (rt, limit, ping) = (self.rt.clone(), self.limit, self.ping);
        let url = self.url.clone().unwrap_or_else(|| address(&setup));
        Box::pin(async move {
            timeout(limit, open(rt, url, setup, ping)).await.unwrap_or_else(|_| {
                Err(LinkClosed { code: None, reason: "The connection to Gemini timed out.".into() })
            })
        })
    }
}

/// Google puts the key into some refusals ("Consumer 'api_key:...' has been suspended").
fn closed(code: Option<u16>, reason: &str, key: &str) -> LinkClosed {
    LinkClosed { code, reason: redact(reason, &[key.to_owned()]) }
}
fn failed(e: &Error, key: &str) -> LinkClosed {
    let Error::Http(answer) = e else { return closed(None, &e.to_string(), key) };
    let status = answer.status().as_u16();
    let body = String::from_utf8_lossy(answer.body().as_deref().unwrap_or_default()).into_owned();
    let said = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(str::to_owned))
        .unwrap_or(body);
    // Redacted before it is cut: half a key would no longer be recognised.
    let said = redact(&said, &[key.to_owned()]);
    closed(Some(status), format!("HTTP {status} {}", elide(&said, 200)).trim_end(), key)
}

async fn open(rt: Handle, url: String, setup: LinkSetup, ping: Duration) -> Result<LinkConn, LinkClosed> {
    init_tls();
    let key = setup.api_key.trim().to_owned();
    let mut request = url.into_client_request().map_err(|e| failed(&e, &key))?;
    let mut secret = HeaderValue::from_str(&key)
        .map_err(|_| closed(None, "The Gemini API key is not valid: it has characters no key has.", &key))?;
    secret.set_sensitive(true);
    request.headers_mut().insert("x-goog-api-key", secret);
    request.headers_mut().insert("content-type", HeaderValue::from_static("application/json"));

    // true: no Nagle delay on 32 ms audio blocks
    let (mut ws, _) = connect_async_with_config(request, None, true).await.map_err(|e| failed(&e, &key))?;
    ws.send(Message::text(wire::setup(&setup).to_string())).await.map_err(|e| failed(&e, &key))?;
    while next(&mut ws, &key, ping * 2).await?.get("setupComplete").is_none() {}

    let (sink, stream) = ws.split();
    let (tx, commands) = mpsc::channel(QUEUE);
    let (events, rx) = mpsc::channel(QUEUE);
    let writer = rt.spawn(write(sink, commands, ping));
    rt.spawn(read(stream, events, writer, key, ping * 2));
    Ok(LinkConn { tx, rx })
}

/// The next JSON message. Err when the connection is over, or no frame came for `quiet`.
async fn next<S>(ws: &mut S, key: &str, quiet: Duration) -> Result<Value, LinkClosed>
where
    S: Stream<Item = Result<Message, Error>> + Unpin,
{
    loop {
        let Ok(frame) = timeout(quiet, ws.next()).await else {
            return Err(closed(None, "The connection timed out: Gemini stopped answering.", key));
        };
        match frame {
            Some(Ok(Message::Close(frame))) => {
                let _ = ws.next().now_or_never(); // one poll sends our half of the goodbye
                let (code, reason) =
                    frame.map_or((1005, String::new()), |f| (f.code.into(), f.reason.to_string()));
                let reason = if reason.is_empty() { "The server closed the connection." } else { &reason };
                return Err(closed(Some(code), reason, key));
            }
            Some(Ok(m @ (Message::Text(_) | Message::Binary(_)))) => {
                match serde_json::from_slice(&m.into_data()) {
                    Ok(v) => return Ok(v),
                    Err(e) => log::warn!("a server message was not JSON: {e}"),
                }
            }
            Some(Ok(_)) => {} // tungstenite answers a ping on the next poll
            Some(Err(e)) => return Err(failed(&e, key)),
            None => return Err(closed(None, "The connection ended without a goodbye.", key)),
        }
    }
}

async fn pump<S>(stream: &mut S, events: &mpsc::Sender<Item>, key: &str, quiet: Duration) -> LinkClosed
where
    S: Stream<Item = Result<Message, Error>> + Unpin,
{
    loop {
        let msg = match next(stream, key, quiet).await {
            Ok(msg) => msg,
            Err(end) => return end,
        };
        if let Some(meta) = msg.get("usageMetadata") {
            log::info!("link.usage {}", wire::usage(meta));
        }
        for event in wire::parse(&msg) {
            if events.send(Ok(event)).await.is_err() {
                return closed(None, "Nobody is listening.", key);
            }
        }
    }
}

/// Owns the end of the connection: whatever happens, exactly one Err goes out last.
async fn read<S>(
    mut stream: S,
    events: mpsc::Sender<Item>,
    mut writer: JoinHandle<String>,
    key: String,
    quiet: Duration,
) where
    S: Stream<Item = Result<Message, Error>> + Unpin,
{
    let end = tokio::select! {
        end = pump(&mut stream, &events, &key, quiet) => end,
        // After a goodbye or a failed send the server's own close frame may still arrive.
        why = async {
            let why = (&mut writer).await;
            sleep(GRACE).await;
            why
        } => closed(None, &why.unwrap_or_else(|_| "The writer stopped.".into()), &key),
        () = events.closed() => {
            if !writer.is_finished() {
                let _ = timeout(GRACE, &mut writer).await; // lets a queued Close go out
            }
            closed(None, "Nobody is listening.", &key)
        }
    };
    writer.abort();
    let _ = events.send(Err(end)).await;
}

/// Sends messages and pings until Close, a dropped sender or an error. Returns why it stopped.
async fn write<S>(mut sink: S, mut commands: mpsc::Receiver<ClientMsg>, ping: Duration) -> String
where
    S: Sink<Message, Error = Error> + Unpin,
{
    let mut beat = interval_at(Instant::now() + ping, ping);
    loop {
        let out = tokio::select! {
            msg = commands.recv() => match msg {
                None | Some(ClientMsg::Close) => break,
                Some(msg) => Message::text(wire::client(&msg).to_string()),
            },
            _ = beat.tick() => Message::Ping(Default::default()),
        };
        if let Err(e) = sink.send(out).await {
            return e.to_string();
        }
    }
    let bye = CloseFrame { code: CloseCode::Normal, reason: "".into() };
    let _ = sink.send(Message::Close(Some(bye))).await; // a dead socket is closed already
    "The connection was closed.".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::tests::full;
    use alfred_core::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    const KEY: &str = "AIzaTESTTESTTESTTESTTESTTEST";
    type Server = WebSocketStream<TcpStream>;

    fn setup() -> LinkSetup {
        LinkSetup { api_key: KEY.into(), ..full() }
    }
    async fn listen() -> (TcpListener, GeminiLink) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Some(format!("ws://{}/live", listener.local_addr().unwrap()));
        (listener, GeminiLink { rt: Handle::current(), limit: Duration::from_secs(5), ping: PING, url })
    }
    #[allow(clippy::result_large_err)]
    async fn accept(listener: TcpListener) -> Server {
        let (tcp, _) = listener.accept().await.unwrap();
        let check = |r: &Request, answer: Response| {
            assert_eq!(r.headers()["x-goog-api-key"], KEY);
            assert_eq!(r.uri(), "/live"); // no key in the address
            Ok(answer)
        };
        tokio_tungstenite::accept_hdr_async(tcp, check).await.unwrap()
    }
    async fn got(ws: &mut Server) -> Value {
        serde_json::from_slice(&ws.next().await.unwrap().unwrap().into_data()).unwrap()
    }
    /// A connected pair, after the setup exchange.
    async fn pair() -> (LinkConn, Server) {
        pair_with(PING).await
    }
    async fn pair_with(ping: Duration) -> (LinkConn, Server) {
        let (listener, mut link) = listen().await;
        link.ping = ping;
        let server = tokio::spawn(async move {
            let mut ws = accept(listener).await;
            assert_eq!(got(&mut ws).await, wire::setup(&setup()));
            ws.send(Message::binary(r#"{"setupComplete":{}}"#)).await.unwrap();
            ws
        });
        let conn = link.connect(setup()).await.unwrap();
        (conn, server.await.unwrap())
    }
    fn frame(code: u16, reason: &str) -> Message {
        Message::Close(Some(CloseFrame { code: code.into(), reason: reason.to_owned().into() }))
    }

    #[test]
    fn the_address_follows_the_tier_and_has_no_key() {
        let tail = "GenerativeService.BidiGenerateContent";
        let base = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage";
        assert_eq!(address(&setup()), format!("{base}.v1alpha.{tail}"));
        assert_eq!(address(&LinkSetup { tier: 1, ..setup() }), format!("{base}.v1beta.{tail}"));
    }

    #[tokio::test]
    async fn a_whole_conversation() {
        let (mut conn, mut server) = pair().await;
        for msg in [ClientMsg::Audio(vec![1, -2]), ClientMsg::AudioEnd, ClientMsg::Text("hi".into())] {
            conn.tx.send(msg.clone()).await.unwrap();
            assert_eq!(got(&mut server).await, wire::client(&msg));
        }
        server.send(Message::text("not json")).await.unwrap();
        server.send(Message::Ping("p".into())).await.unwrap();
        let spoken = r#"{"serverContent":{"modelTurn":{"parts":[{"inlineData":{"data":"AQD+/w=="}}]}}}"#;
        server.send(Message::binary(spoken)).await.unwrap();
        server.send(Message::text(r#"{"serverContent":{"turnComplete":true}}"#)).await.unwrap();
        assert_eq!(conn.rx.recv().await, Some(Ok(ServerEvent::Audio(vec![1, -2]))));
        assert_eq!(conn.rx.recv().await, Some(Ok(ServerEvent::TurnDone)));
        assert_eq!(server.next().await.unwrap().unwrap(), Message::Pong("p".into()));

        server.send(frame(1011, &format!("Internal error for {KEY}"))).await.unwrap();
        let end = LinkClosed { code: Some(1011), reason: "Internal error for ***".into() };
        assert_eq!(conn.rx.recv().await, Some(Err(end)));
        assert_eq!(conn.rx.recv().await, None);
        conn.tx.closed().await; // sending fails from now on
        assert!(server.next().await.unwrap().unwrap().is_close()); // our half of the goodbye
    }

    #[tokio::test]
    async fn close_says_goodbye_and_ends_the_stream() {
        let (mut conn, mut server) = pair().await;
        conn.tx.send(ClientMsg::Close).await.unwrap();
        assert_eq!(server.next().await.unwrap().unwrap(), frame(1000, ""));
        let _ = server.next().await; // sends the answer
        assert_eq!(conn.rx.recv().await.unwrap().unwrap_err().code, Some(1000));
        assert_eq!(conn.rx.recv().await, None);

        let (conn, mut server) = pair().await;
        conn.tx.send(ClientMsg::Close).await.unwrap();
        drop(conn); // right away: the goodbye still goes out
        assert_eq!(server.next().await.unwrap().unwrap(), frame(1000, ""));
    }

    #[tokio::test]
    async fn a_lost_connection_has_no_code() {
        let (mut conn, server) = pair().await;
        drop(server);
        assert_eq!(conn.rx.recv().await.unwrap().unwrap_err().code, None);
        assert_eq!(conn.rx.recv().await, None);
    }

    #[tokio::test]
    async fn pings_keep_a_quiet_connection_and_find_a_dead_one() {
        let (mut conn, mut server) = pair_with(Duration::from_millis(200)).await;
        let answering = async { while server.next().await.is_some() {} }; // reading sends the pongs
        tokio::select! {
            got = conn.rx.recv() => panic!("ended while the server answered: {got:?}"),
            () = answering => panic!("the server lost the connection"),
            () = sleep(Duration::from_millis(1000)) => {}
        }
        // The socket stays open, but nobody answers: what a lost Wi-Fi looks like.
        let end = timeout(Duration::from_secs(5), conn.rx.recv()).await.unwrap().unwrap().unwrap_err();
        assert!(end.code.is_none() && end.reason.contains("timed out"), "{end:?}");
        assert_eq!(conn.rx.recv().await, None);
    }

    #[tokio::test]
    async fn a_refused_setup_keeps_the_code_and_reason() {
        let (listener, link) = listen().await;
        let server = tokio::spawn(async move {
            let mut ws = accept(listener).await;
            got(&mut ws).await;
            ws.send(frame(1007, "API key not valid")).await.unwrap();
            let _ = ws.next().await;
        });
        let end = link.connect(setup()).await.err().unwrap();
        assert_eq!(end, LinkClosed { code: Some(1007), reason: "API key not valid".into() });
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_refused_upgrade_gives_the_status_without_the_key() {
        let (listener, link) = listen().await;
        let server = tokio::spawn(async move {
            let (mut tcp, _) = listener.accept().await.unwrap();
            let _ = tcp.read(&mut [0; 4096]).await.unwrap();
            let body = json!({"error": {"message": format!("Consumer 'api_key:{KEY}' has been suspended.")}})
                .to_string();
            let head = format!("HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\n\r\n", body.len());
            tcp.write_all((head + &body).as_bytes()).await.unwrap();
        });
        let end = link.connect(setup()).await.err().unwrap();
        assert_eq!(end.code, Some(403));
        assert!(end.reason.starts_with("HTTP 403") && !end.reason.contains(KEY), "{}", end.reason);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn network_faults_and_the_time_limit_have_no_code() {
        let (listener, mut link) = listen().await;
        link.limit = Duration::from_millis(30); // accepts at the TCP level, then silence
        let end = link.connect(setup()).await.err().unwrap();
        assert_eq!(end, LinkClosed { code: None, reason: "The connection to Gemini timed out.".into() });
        drop(listener);
        link.limit = Duration::from_secs(5);
        assert_eq!(link.connect(setup()).await.err().unwrap().code, None);
        let end = link.connect(LinkSetup { api_key: "bad\nkey".into(), ..setup() }).await.err().unwrap();
        assert!(end.code.is_none() && end.reason.contains("API key") && !end.reason.contains("bad"));
    }

    /// Setups only: no question is asked. Prints which ones the real server takes.
    #[tokio::test]
    #[ignore = "opens real connections with the key in config/api_keys.json"]
    async fn the_real_server_takes_the_setups() {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../config/api_keys.json");
        let keys: alfred_core::Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let api_key = keys["gemini_api_key"].as_str().unwrap().to_owned();
        let link = GeminiLink::new(tokio::runtime::Handle::current(), Duration::from_secs(15));
        let model = |m: &str| format!("models/{m}");
        for (model, language) in [
            (alfred_core::link::LIVE_MODEL.to_owned(), None),
            (alfred_core::link::LIVE_MODEL.to_owned(), Some("en".to_owned())),
            (model("gemini-2.5-flash-native-audio-latest"), Some("en".to_owned())),
            (model("gemini-3.8-live"), Some("en".to_owned())),
            (model("gemini-4-live"), Some("en".to_owned())),
        ] {
            let name = format!("{model} {language:?}");
            let s = LinkSetup { api_key: api_key.clone(), model, language, resume_handle: None, ..full() };
            let end = link.connect(s).await.err().map(|e| (e.code, e.reason));
            eprintln!("{name}: refused={end:?}");
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }
}
