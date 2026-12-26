//! Routes and sockets.
use std::sync::{Arc, Weak};
use std::time::Duration;

use alfred_core::services::Phone;
use alfred_core::{Event, Value, json};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::StreamExt;
use tokio::sync::broadcast::{self, error::RecvError};

use crate::pairing::Redeem;
use crate::upload::{self, MAX_UPLOAD};
use crate::{Feeds, PhoneLink};

pub(crate) const MAX_BODY: usize = 64 * 1024; // JSON bodies
pub(crate) const MAX_TEXT: usize = 4000;
const PAGE: &str = include_str!("phone.html");
const HEADERS: [(&str, &str); 5] = [
    ("cache-control", "no-store"),
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    // Not no-referrer: some browsers then send "Origin: null" on the page's own POSTs.
    ("referrer-policy", "same-origin"),
    (
        "content-security-policy",
        "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; \
         connect-src 'self' wss:; frame-ancestors 'none'",
    ),
];

#[derive(Clone)]
struct App {
    link: Weak<PhoneLink>,
    feeds: Feeds,
    origin: Arc<str>,
}

pub(crate) fn router(link: Weak<PhoneLink>, feeds: Feeds, origin: String) -> Router {
    let app = App { link, feeds, origin: origin.into() };
    Router::new()
        .route("/", get(|| async { Html(PAGE) }))
        .route("/pair", post(pair))
        .route("/state", get(state))
        .route("/text", post(text))
        .route("/action", post(action))
        .route("/upload", post(receive))
        .route("/ws/events", get(events_socket))
        .route("/ws/audio", get(audio_socket))
        .layer(from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

/// Same origin for everything that acts or upgrades; security headers on every answer. A browser
/// always sends Origin on those, so a request without one is not a web page.
async fn guard(State(app): State<App>, req: Request, next: Next) -> Response {
    let checked = req.method() != Method::GET || req.uri().path().starts_with("/ws/");
    let foreign = req.headers().get(header::ORIGIN).is_some_and(|o| o.as_bytes() != app.origin.as_bytes());
    let mut res =
        if checked && foreign { fail(StatusCode::FORBIDDEN, "Wrong origin.") } else { next.run(req).await };
    for (name, value) in HEADERS {
        res.headers_mut().insert(name, header::HeaderValue::from_static(value));
    }
    res
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json")], body.to_string()).into_response()
}
fn fail(status: StatusCode, text: &str) -> Response {
    reply(status, json!({"error": text}))
}
fn ok() -> Response {
    reply(StatusCode::OK, json!({"ok": true}))
}

/// The link, when the request carries a live bearer token; activity re-arms the idle timer.
fn authed(app: &App, headers: &HeaderMap) -> Result<Arc<PhoneLink>, Response> {
    let value = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or("");
    let token = value
        .split_once(' ')
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map_or("", |(_, t)| t.trim());
    match app.link.upgrade().filter(|l| l.auth.lock().token_ok(token)) {
        Some(link) => {
            link.touch();
            Ok(link)
        }
        None => Err(fail(StatusCode::UNAUTHORIZED, "Pair this phone first.")),
    }
}

/// The request body, or None when it is larger than cap.
async fn read(body: Body, cap: usize) -> Option<Vec<u8>> {
    let mut stream = body.into_data_stream();
    let mut data = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk: Bytes = chunk.ok()?;
        if data.len() + chunk.len() > cap {
            return None;
        }
        data.extend_from_slice(&chunk);
    }
    Some(data)
}

/// One string field of a JSON body; "" when the body is too large or not an object.
async fn field(body: Body, name: &str) -> String {
    let data = read(body, MAX_BODY).await.unwrap_or_default();
    let value: Value = serde_json::from_slice(&data).unwrap_or_default();
    value[name].as_str().unwrap_or("").to_owned()
}

async fn pair(State(app): State<App>, body: Body) -> Response {
    let code = field(body, "code").await.trim().to_uppercase();
    let refused = || fail(StatusCode::FORBIDDEN, "That code is wrong or has expired.");
    let Some(link) = app.link.upgrade() else { return refused() };
    let now = link.core.clock.mono();
    let result = link.auth.lock().redeem(&code, now);
    match result {
        Redeem::Token(token) => {
            link.touch();
            reply(StatusCode::OK, json!({"token": token}))
        }
        Redeem::Refused => refused(),
        Redeem::TooMany => fail(StatusCode::TOO_MANY_REQUESTS, "Too many attempts. Wait a minute."),
    }
}

async fn state(State(app): State<App>, headers: HeaderMap) -> Response {
    match authed(&app, &headers) {
        Ok(link) => reply(StatusCode::OK, link.snapshot()),
        Err(no) => no,
    }
}

async fn text(State(app): State<App>, headers: HeaderMap, body: Body) -> Response {
    let link = match authed(&app, &headers) {
        Ok(link) => link,
        Err(no) => return no,
    };
    let said: String = field(body, "text").await.trim().chars().take(MAX_TEXT).collect();
    if said.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "No text.");
    }
    link.core.bus.publish(Event::UserText { text: said, source: "phone".into() });
    ok()
}

async fn action(State(app): State<App>, headers: HeaderMap, body: Body) -> Response {
    let link = match authed(&app, &headers) {
        Ok(link) => link,
        Err(no) => return no,
    };
    if !link.act(&field(body, "action").await) {
        return fail(StatusCode::BAD_REQUEST, "Unknown action.");
    }
    ok()
}

async fn receive(State(app): State<App>, headers: HeaderMap, body: Body) -> Response {
    let link = match authed(&app, &headers) {
        Ok(link) => link,
        Err(no) => return no,
    };
    let large = || fail(StatusCode::PAYLOAD_TOO_LARGE, "That file is too large.");
    let header = |name| headers.get(name).and_then(|v: &header::HeaderValue| v.to_str().ok());
    let declared = header("content-length").and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|n| n > MAX_UPLOAD) {
        return large();
    }
    let name = upload::safe_name(header("x-filename").unwrap_or(""));
    let Some(data) = read(body, MAX_UPLOAD).await else { return large() };
    if data.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "Empty file.");
    }
    let folder = link.core.paths.home_root().join("uploads");
    let saved = tokio::task::spawn_blocking(move || upload::save(&folder, &name, &data)).await;
    let Ok(Ok(dest)) = saved else {
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "The file could not be saved.");
    };
    let name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    link.core.bus.publish(Event::FileAttached { path: dest.to_string_lossy().into_owned() });
    reply(StatusCode::OK, json!({"ok": true, "name": name}))
}

async fn events_socket(State(app): State<App>, ws: WebSocketUpgrade) -> Response {
    let feed = app.feeds.events.clone();
    upgrade(app, ws, feed, true)
}
async fn audio_socket(State(app): State<App>, ws: WebSocketUpgrade) -> Response {
    let feed = app.feeds.audio.clone();
    upgrade(app, ws, feed, false)
}
fn upgrade(app: App, ws: WebSocketUpgrade, feed: broadcast::Sender<Message>, hello: bool) -> Response {
    ws.max_message_size(1 << 20).on_upgrade(move |ws| socket(app, ws, feed, hello))
}

/// Browsers cannot set headers on a WebSocket, so the first frame is the token. Whatever the phone
/// sends afterwards (its microphone included) is read and dropped.
async fn socket(app: App, mut ws: WebSocket, feed: broadcast::Sender<Message>, hello: bool) {
    let mut closed = app.feeds.closed.subscribe();
    let first = tokio::time::timeout(Duration::from_secs(5), ws.recv()).await;
    let link = app
        .link
        .upgrade()
        .filter(|l| matches!(&first, Ok(Some(Ok(Message::Text(t)))) if l.auth.lock().token_ok(t.as_str())));
    let Some(link) = link.filter(|_| !*closed.borrow()) else {
        let frame = CloseFrame { code: 4001, reason: "".into() };
        let _ = ws.send(Message::Close(Some(frame))).await; // the peer may be gone already
        return;
    };
    let was_linked = link.is_linked();
    let mut queue = feed.subscribe();
    link.touch();
    if !was_linked {
        link.core.bus.publish(Event::PhoneLinked { linked: true });
    }
    let mut greeting = hello.then(|| {
        let mut msg = link.snapshot();
        msg["type"] = "hello".into();
        msg["history"] = link.mirror.lock().history.iter().cloned().collect();
        Message::text(msg.to_string())
    });
    loop {
        let out = match greeting.take() {
            Some(msg) => msg,
            None => tokio::select! {
                _ = closed.wait_for(|c| *c) => break,
                item = queue.recv() => match item {
                    Ok(msg) => msg,
                    Err(RecvError::Lagged(_)) => continue, // the oldest were dropped
                    Err(RecvError::Closed) => break,
                },
                got = ws.recv() => match got {
                    Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                    Some(Ok(_)) => continue,
                },
            },
        };
        // A phone that stopped reading must not hold the socket open for ever.
        let sent = tokio::time::timeout(Duration::from_secs(10), ws.send(out)).await;
        if !matches!(sent, Ok(Ok(()))) {
            break;
        }
    }
    drop(queue);
    link.touch();
    if !link.is_linked() {
        link.core.bus.publish(Event::PhoneLinked { linked: false });
    }
}
