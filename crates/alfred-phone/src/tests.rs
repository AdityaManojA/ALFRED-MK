//! The link over 127.0.0.1 without TLS, with a hand-written client.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use alfred_core::audio::SpeakerSink;
use alfred_core::testkit::{TestBed, rt};

use super::*;
use crate::server::MAX_BODY;
use crate::upload::MAX_UPLOAD;

#[derive(Default)]
struct Speaker {
    taps: Arc<Mutex<Vec<TapFn>>>,
}
impl SpeakerSink for Speaker {
    fn open(&self) {}
    fn close(&self) {}
    fn reopen(&self) {}
    fn play(&self, pcm: &[i16]) {
        let taps = self.taps.lock().clone();
        taps.iter().for_each(|t| t(pcm));
    }
    fn flush(&self) {}
    fn pending_s(&self) -> f64 {
        0.0
    }
    fn idle_since(&self) -> Option<f64> {
        None
    }
    fn on_drained(&self, _f: Arc<dyn Fn() + Send + Sync>) {}
    fn add_tap(&self, f: TapFn) -> Guarded {
        self.taps.lock().push(f);
        let taps = self.taps.clone();
        Guarded { undo: Some(Box::new(move || taps.lock().clear())) }
    }
    fn device_name(&self) -> String {
        "fake".into()
    }
}

fn loopback() -> Option<Ipv4Addr> {
    Some(Ipv4Addr::LOCALHOST)
}

struct Rig {
    bed: TestBed,
    link: Arc<PhoneLink>,
    speaker: Arc<Speaker>,
}
impl Drop for Rig {
    fn drop(&mut self) {
        Phone::stop(&*self.link);
    }
}

fn rig_with(tls: bool) -> Rig {
    let bed = TestBed::new();
    let speaker = Arc::new(Speaker::default());
    bed.services.audio_out.set(speaker.clone());
    let net = Net { ip: loopback, port: 0, tls };
    let link = PhoneLink::new(bed.core.clone(), &bed.services, rt(), net);
    Rig { bed, link, speaker }
}
/// Started, with its first code.
fn rig() -> Rig {
    let rig = rig_with(false);
    rig.link.start_pairing();
    rig
}

impl Rig {
    fn pairing(&self) -> (String, String, String) {
        match self.bed.seen(EventKind::PhonePairing).pop() {
            Some(Event::PhonePairing { url, code, qr_png }) => (url, code, qr_png),
            _ => panic!("no pairing"),
        }
    }
    fn addr(&self) -> String {
        let url = self.link.url().expect("not serving");
        url.split('/').nth(2).unwrap().to_owned()
    }
    /// (status, head, body). `body` is sent as given, after the headers.
    fn http(&self, method: &str, path: &str, headers: &str, body: &[u8]) -> (u16, String, String) {
        let mut tcp = TcpStream::connect(self.addr()).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let head = format!("{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{headers}\r\n");
        tcp.write_all(head.as_bytes()).unwrap();
        tcp.write_all(body).unwrap();
        let mut out = vec![];
        let _ = tcp.read_to_end(&mut out); // a refusal may reset after the answer
        let out = String::from_utf8_lossy(&out).into_owned();
        let status = out.get(9..12).and_then(|s| s.parse().ok()).expect("no answer");
        let (head, body) = out.split_once("\r\n\r\n").unwrap();
        (status, head.to_lowercase(), body.to_owned())
    }
    fn post(&self, path: &str, headers: &str, body: &[u8]) -> (u16, Value) {
        let headers = format!("{headers}Content-Length: {}\r\n", body.len());
        let (status, _, body) = self.http("POST", path, &headers, body);
        (status, serde_json::from_str(&body).unwrap_or_default())
    }
    fn redeem(&self, code: &str) -> (u16, Value) {
        self.post("/pair", "", json!({"code": code}).to_string().as_bytes())
    }
    /// The Authorization header line of a freshly paired phone.
    fn bearer(&self) -> String {
        let (status, body) = self.redeem(&self.pairing().1);
        assert_eq!(status, 200);
        format!("Authorization: Bearer {}\r\n", body["token"].as_str().unwrap())
    }
    fn socket(&self, path: &str, origin: Option<&str>) -> (u16, BufReader<TcpStream>) {
        let tcp = TcpStream::connect(self.addr()).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let origin = origin.map(|o| format!("Origin: {o}\r\n")).unwrap_or_default();
        let mut stream = BufReader::new(tcp);
        let head = format!(
            "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n{origin}\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        );
        stream.get_mut().write_all(head.as_bytes()).unwrap();
        let mut line = String::new();
        stream.read_line(&mut line).unwrap();
        let status = line.get(9..12).and_then(|s| s.parse().ok()).unwrap();
        while line != "\r\n" {
            line.clear();
            stream.read_line(&mut line).unwrap();
        }
        (status, stream)
    }
}

/// A masked client frame (zero mask) of at most 125 bytes.
fn send(ws: &mut BufReader<TcpStream>, opcode: u8, data: &[u8]) {
    let mut frame = vec![0x80 | opcode, 0x80 | data.len() as u8, 0, 0, 0, 0];
    frame.extend_from_slice(data);
    ws.get_mut().write_all(&frame).unwrap();
}
fn recv(ws: &mut BufReader<TcpStream>) -> (u8, Vec<u8>) {
    let mut head = [0; 2];
    ws.read_exact(&mut head).unwrap();
    let mut len = usize::from(head[1] & 0x7f);
    if len == 126 {
        let mut wide = [0; 2];
        ws.read_exact(&mut wide).unwrap();
        len = usize::from(u16::from_be_bytes(wide));
    }
    let mut data = vec![0; len];
    ws.read_exact(&mut data).unwrap();
    (head[0] & 0x0f, data)
}
fn recv_json(ws: &mut BufReader<TcpStream>) -> Value {
    serde_json::from_slice(&recv(ws).1).unwrap()
}
fn wait_for(what: impl Fn() -> bool) {
    let start = Instant::now();
    while !what() {
        assert!(start.elapsed() < Duration::from_secs(5), "timed out");
        std::thread::yield_now();
    }
}
fn linked(bed: &TestBed) -> Vec<bool> {
    let flag = |e| match e {
        Event::PhoneLinked { linked } => linked,
        _ => false,
    };
    bed.seen(EventKind::PhoneLinked).into_iter().map(flag).collect()
}

#[test]
fn install_binds_nothing() {
    let mut bed = TestBed::new();
    let lifecycles = bed.install(rt(), super::install).unwrap();
    assert_eq!(lifecycles.iter().map(|l| l.name()).collect::<Vec<_>>(), ["phone"]);
    assert!(bed.services.phone.get().is_some_and(|p| !p.is_linked()));
    assert!(bed.core.bus.has_subscribers(EventKind::PairPhoneRequested));
    assert_eq!((bed.time.armed(), bed.registry.names().len()), (0, 0));
    lifecycles.iter().for_each(|l| l.stop());
    assert!(!bed.core.paths.home_root().join("phone_cert").exists());
}

#[test]
fn pairing_starts_one_server_and_writes_a_qr() {
    let rig = rig();
    let (url, code, qr) = rig.pairing();
    assert!(url.starts_with("http://127.0.0.1:") && code.len() == 6);
    assert!(std::fs::read(&qr).unwrap().starts_with(b"\x89PNG"));
    assert!(std::path::Path::new(&qr).starts_with(rig.bed.core.paths.cache_dir()));
    rig.link.start_pairing();
    let (again, fresh, _) = rig.pairing();
    assert!(again == url && fresh != code);
    assert_eq!(rig.bed.time.armed(), 1);
}

#[test]
fn https_serves_with_the_stored_certificate() {
    let rig = rig_with(true);
    rig.link.start_pairing();
    let addr = rig.addr();
    let pem = rig.bed.core.paths.home_root().join("phone_cert/127.0.0.1.crt");
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from_pem_slice(&std::fs::read(pem).unwrap()).unwrap()).unwrap();
    #[allow(deprecated)]
    let ring = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(ring)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = "127.0.0.1".try_into().unwrap();
    let mut tls = rustls::ClientConnection::new(Arc::new(config), name).unwrap();
    let mut tcp = TcpStream::connect(addr).unwrap();
    let mut stream = rustls::Stream::new(&mut tls, &mut tcp);
    stream.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    let _ = stream.read_to_string(&mut out);
    assert!(out.starts_with("HTTP/1.1 200") && out.contains("<title>Alfred</title>"), "{out}");
}

#[test]
fn no_address_and_no_server_are_toasts() {
    let rig = rig_with(false);
    let link = PhoneLink::new(
        rig.bed.core.clone(),
        &rig.bed.services,
        rt(),
        Net { ip: || None, port: 0, tls: false },
    );
    link.start_pairing();
    let bad = PhoneLink::new(
        rig.bed.core.clone(),
        &rig.bed.services,
        rt(),
        Net { ip: || Some(Ipv4Addr::new(192, 0, 2, 1)), port: 0, tls: false }, // not ours to bind
    );
    bad.start_pairing();
    let toasts = format!("{:?}", rig.bed.seen(EventKind::Toast));
    assert!(toasts.contains("network address") && toasts.contains("could not start"), "{toasts}");
    assert!(rig.bed.seen(EventKind::PhonePairing).is_empty() && bad.url().is_none());
}

#[test]
fn a_server_whose_qr_fails_still_idles_out() {
    let rig = rig_with(false);
    let cache = rig.bed.core.paths.cache_dir();
    std::fs::create_dir_all(cache.join("phone_qr.png")).unwrap(); // cannot be replaced by a file
    rig.link.start_pairing();
    assert!(rig.bed.seen(EventKind::PhonePairing).is_empty() && rig.link.url().is_some());
    rig.bed.time.advance(IDLE_S + 1.0);
    assert!(rig.link.url().is_none());
}

#[test]
fn a_toast_or_pairing_handler_may_stop_the_link() {
    let rig = rig_with(false);
    let weak = Arc::downgrade(&rig.link);
    let _sub = rig.bed.core.bus.subscribe(
        &[EventKind::PhonePairing],
        Arc::new(move |_| {
            if let Some(link) = weak.upgrade() {
                Phone::stop(&*link);
            }
        }),
    );
    rig.link.start_pairing(); // deadlocks if published under the start/stop lock
    assert!(rig.link.url().is_none());
}

#[test]
fn wrong_used_and_expired_codes_are_refused() {
    let rig = rig();
    let code = rig.pairing().1;
    assert_eq!(rig.redeem("ZZZZZZ").0, 403);
    assert_eq!(rig.post("/pair", "", b"not json").0, 403);
    let (status, body) = rig.redeem(&format!(" {} ", code.to_lowercase())); // typed by hand
    assert!(status == 200 && body["token"].as_str().unwrap().len() >= 40);
    assert_eq!(rig.redeem(&code).0, 403);
    rig.link.start_pairing();
    let code = rig.pairing().1;
    rig.bed.time.advance(pairing::CODE_TTL_S + 1.0);
    assert_eq!(rig.redeem(&code).0, 403);
}

#[test]
fn guessing_voids_the_code_and_is_rate_limited() {
    let rig = rig();
    let code = rig.pairing().1;
    for _ in 0..pairing::CODE_TRIES {
        assert_eq!(rig.redeem("AAAAAA").0, 403);
    }
    assert_eq!(rig.redeem(&code).0, 403);
    let statuses: Vec<u16> = (0..pairing::PAIR_PER_MIN).map(|_| rig.redeem("AAAAAA").0).collect();
    assert_eq!(statuses.last(), Some(&429));
}

#[test]
fn every_route_needs_the_bearer_and_the_right_origin() {
    let rig = rig();
    let auth = rig.bearer();
    let before = rig.bed.events.lock().len();
    let body = br#"{"text":"x","action":"interrupt"}"#;
    for headers in ["", "Authorization: Bearer nope\r\n", "Authorization: Basic x\r\n"] {
        assert_eq!(rig.http("GET", "/state", headers, b"").0, 401);
        for path in ["/text", "/action", "/upload"] {
            assert_eq!(rig.post(path, headers, body).0, 401);
        }
    }
    let foreign = format!("{auth}Origin: https://evil.example\r\n");
    for path in ["/pair", "/text", "/action", "/upload"] {
        assert_eq!(rig.post(path, &foreign, body).0, 403);
    }
    assert_eq!(rig.socket("/ws/events", Some("https://evil.example")).0, 403);
    assert_eq!(rig.bed.events.lock().len(), before);
    let own = format!("{auth}Origin: {}\r\n", rig.pairing().0.trim_end_matches('/'));
    assert_eq!(rig.post("/action", &own, body).0, 200);
    assert!(!rig.bed.core.paths.home_root().join("uploads").exists());
}

#[test]
fn only_the_listed_routes_exist_with_security_headers() {
    let rig = rig();
    let auth = rig.bearer();
    for path in ["/docs", "/openapi.json", "/uploads/x", "/api/action"] {
        assert_eq!(rig.http("GET", path, &auth, b"").0, 404);
    }
    let (status, head, page) = rig.http("GET", "/", "", b"");
    assert!(status == 200 && page.contains("<title>Alfred</title>"));
    assert!(!page.contains("http://") && !page.contains("https://")); // no external assets
    for want in ["cache-control: no-store", "nosniff", "default-src 'none'", "x-frame-options: deny"] {
        assert!(head.contains(want), "{want}: {head}");
    }
}

/// Nothing on the Mac takes phone audio, so the page must not record it or wake the room.
#[test]
fn the_page_only_listens() {
    let page = include_str!("phone.html");
    assert!(page.contains(">Listen</button>") && page.contains("/ws/audio"));
    assert!(!page.contains("getUserMedia") && !page.contains(">Talk<"));
    assert_eq!(page.matches(r#"action: "wake""#).count(), 1); // the Wake button alone
}

#[test]
fn state_text_and_actions_reach_the_bus() {
    let rig = rig();
    let auth = rig.bearer();
    let state = || {
        let (status, _, body) = rig.http("GET", "/state", &auth, b"");
        assert_eq!(status, 200);
        serde_json::from_str::<Value>(&body).unwrap()
    };
    assert_eq!(state(), json!({"state": "idle", "muted": false, "linked": false, "name": "Alfred"}));
    rig.bed.core.bus.publish(Event::StateChanged { state: State::Speaking });
    rig.bed.core.bus.publish(Event::MicMuted { muted: true });
    assert_eq!((state()["state"].clone(), state()["muted"].clone()), (json!("speaking"), json!(true)));

    assert_eq!(rig.post("/text", &auth, br#"{"text":"  lights off  "}"#).0, 200);
    assert_eq!(rig.post("/text", &auth, br#"{"text":"   "}"#).0, 400);
    assert_eq!(rig.post("/text", &auth, &vec![b'x'; MAX_BODY + 1]).0, 400);
    let said = rig.bed.seen(EventKind::UserText);
    assert_eq!(said, [Event::UserText { text: "lights off".into(), source: "phone".into() }]);

    let act = |name: &str| rig.post("/action", &auth, json!({"action": name}).to_string().as_bytes()).0;
    assert_eq!(["interrupt", "mute", "unmute"].map(act), [200, 200, 200]);
    assert_eq!(rig.bed.seen(EventKind::Interrupt).len(), 1);
    let muted = [true, false].map(|muted| Event::SetMuted { muted });
    assert_eq!(rig.bed.seen(EventKind::SetMuted), muted);
    assert_eq!(act("wake"), 200); // already awake
    assert!(rig.bed.seen(EventKind::ToggleAwake).is_empty());
    *rig.bed.session.awake.lock() = false;
    assert_eq!(act("wake"), 200);
    assert_eq!(rig.bed.seen(EventKind::ToggleAwake).len(), 1);
    let before = rig.bed.events.lock().len();
    for bad in ["screenshot", "open_app", "toggle_mute", "", "WAKE"] {
        assert_eq!(act(bad), 400);
    }
    assert_eq!(rig.bed.events.lock().len(), before);
}

#[test]
fn uploads_land_under_home_and_are_capped() {
    let rig = rig();
    let auth = rig.bearer();
    let folder = rig.bed.core.paths.home_root().join("uploads");
    let named = |name: &str| format!("{auth}X-Filename: {name}\r\n");
    let (status, body) = rig.post("/upload", &named("..%2F..%2Fnotes%20a.txt"), b"0123456789");
    assert_eq!((status, &body["name"]), (200, &json!("notes a.txt")));
    assert_eq!(std::fs::read(folder.join("notes a.txt")).unwrap(), b"0123456789");
    assert_eq!(rig.post("/upload", &named("notes a.txt"), b"abc").1["name"], "notes a-1.txt");
    let path = folder.join("notes a.txt").to_string_lossy().into_owned();
    assert_eq!(rig.bed.seen(EventKind::FileAttached).first(), Some(&Event::FileAttached { path }));

    // Declared too large: refused before the body.
    let declared = format!("{auth}Content-Length: {}\r\n", MAX_UPLOAD + 1);
    assert_eq!(rig.http("POST", "/upload", &declared, b"").0, 413);
    // No Content-Length: counted while reading.
    let mut chunked = format!("{:x}\r\n", MAX_UPLOAD + 1).into_bytes();
    chunked.resize(chunked.len() + MAX_UPLOAD + 1, b'0');
    let headers = format!("{auth}Transfer-Encoding: chunked\r\n");
    assert_eq!(rig.http("POST", "/upload", &headers, &chunked).0, 413);
    assert_eq!(rig.post("/upload", &auth, b"").0, 400);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
    assert_eq!(rig.bed.seen(EventKind::FileAttached).len(), 2);
}

#[test]
fn sockets_need_the_token_and_mirror_the_conversation() {
    let rig = rig();
    let token = rig.bearer().trim().rsplit(' ').next().unwrap().to_owned();
    for path in ["/ws/events", "/ws/audio"] {
        let (status, mut ws) = rig.socket(path, None);
        assert_eq!(status, 101);
        send(&mut ws, 1, b"wrong");
        assert_eq!(recv(&mut ws), (8, 4001u16.to_be_bytes().to_vec()));
    }
    assert!(linked(&rig.bed).is_empty());
    let bus = &rig.bed.core.bus;
    let line = |text: &str, is_final| Event::Transcript { role: Role::Alfred, text: text.into(), is_final };
    bus.publish(line("hi", true));
    bus.publish(line("par", false));

    let (_, mut events) = rig.socket("/ws/events", Some(rig.pairing().0.trim_end_matches('/')));
    send(&mut events, 1, token.as_bytes());
    let hello = recv_json(&mut events);
    assert_eq!((&hello["type"], &hello["linked"]), (&json!("hello"), &json!(true)));
    assert_eq!(hello["history"].as_array().unwrap().len(), 1);
    assert_eq!(linked(&rig.bed), [true]);
    bus.publish(line("Done.", true));
    let want = json!({"type": "transcript", "role": "alfred", "text": "Done.", "final": true});
    assert_eq!(recv_json(&mut events), want);
    bus.publish(Event::StateChanged { state: State::Thinking });
    assert_eq!(recv_json(&mut events), json!({"type": "state", "state": "thinking"}));
    bus.publish(Event::MicMuted { muted: true });
    assert_eq!(recv_json(&mut events), json!({"type": "muted", "muted": true}));

    rig.speaker.play(&[9]); // nobody listening to the voice yet
    let (_, mut audio) = rig.socket("/ws/audio", None);
    send(&mut audio, 1, token.as_bytes());
    send(&mut audio, 2, &[1, 0, 2, 0]); // anything else the phone sends is ignored
    wait_for(|| rig.link.feeds().unwrap().audio.receiver_count() == 1);
    rig.speaker.play(&[1, -2]);
    assert_eq!(recv(&mut audio), (2, vec![1, 0, 0xfe, 0xff]));
    bus.publish(Event::Interrupt);
    assert_eq!(recv(&mut audio), (1, b"flush".to_vec()));

    send(&mut audio, 8, &[]);
    send(&mut events, 8, &[]);
    wait_for(|| !rig.link.is_linked() && linked(&rig.bed).contains(&false));
}

#[test]
fn a_full_queue_drops_the_oldest() {
    let feeds = Feeds::new();
    let mut slow = feeds.audio.subscribe();
    for i in 0..1000u32 {
        feeds.audio.send(Message::text(i.to_string())).unwrap();
    }
    assert!(matches!(slow.try_recv(), Err(broadcast::error::TryRecvError::Lagged(n)) if n >= 700));
    assert_ne!(slow.try_recv().unwrap(), Message::text("0"));
}

#[test]
fn stop_revokes_everything() {
    let rig = rig();
    let token = rig.bearer().trim().rsplit(' ').next().unwrap().to_owned();
    let (_, mut ws) = rig.socket("/ws/events", None);
    send(&mut ws, 1, token.as_bytes());
    recv(&mut ws);
    assert_eq!(rig.speaker.taps.lock().len(), 1);
    Phone::stop(&*rig.link);
    let mut rest = vec![];
    let _ = ws.read_to_end(&mut rest); // the socket is closed, not left hanging
    assert!(!rig.link.auth.lock().token_ok(&token) && rig.link.url().is_none());
    assert!(rig.speaker.taps.lock().is_empty());
    rig.bed.core.bus.publish(Event::MicMuted { muted: true });
    assert!(!rig.link.mirror.lock().muted); // no longer subscribed
    assert_eq!((rig.bed.time.armed(), linked(&rig.bed).last()), (0, Some(&false)));
    Phone::stop(&*rig.link); // twice is harmless
    rig.link.start_pairing(); // and it can start again
    assert_eq!(rig.redeem(&rig.pairing().1).0, 200);
}

#[test]
fn an_idle_server_stops_unless_a_phone_is_connected() {
    let rig = rig();
    let token = rig.bearer().trim().rsplit(' ').next().unwrap().to_owned();
    let (_, mut ws) = rig.socket("/ws/events", None);
    send(&mut ws, 1, token.as_bytes());
    recv(&mut ws);
    rig.bed.time.advance(IDLE_S + 1.0);
    assert!(rig.link.url().is_some() && rig.bed.time.armed() == 1);
    send(&mut ws, 8, &[]);
    wait_for(|| !rig.link.is_linked() && linked(&rig.bed).contains(&false));
    rig.bed.time.advance(IDLE_S + 1.0);
    assert!(rig.link.url().is_none() && rig.bed.time.armed() == 0);
}
