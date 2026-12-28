//! The cases of the Python test_mail.py and test_tools_comms.py, on fakes.
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use alfred_core::audio::{ChunkFn, MicSource, TapFn, WakeDetector};
use alfred_core::bus::{Event, EventKind, State, WakeState};
use alfred_core::confirm::pending;
use alfred_core::platform::{Guarded, Platform};
use alfred_core::services::Mail;
use alfred_core::testkit::{FakePlatform, TestBed, assert_matches_legacy, rt};
use alfred_core::tool::Then;
use alfred_core::{Lifecycle, Res, json};
use parking_lot::Mutex;

use crate::gmail::{Fail, Gmail, Login, NOT_SET_UP, Outgoing, Wire};
use crate::meeting::{Recorder, wav_header};
use crate::{imap, message};

const PASSWORD: &str = "abcd efgh ijkl mnop";
const PACKED: &str = "abcdefghijklmnop";

fn raw(n: usize) -> Vec<u8> {
    format!("From: \"Sender {n}\" <s{n}@example.com>\r\nSubject: Subject {n}\r\n\r\nBody  {n}\r\n")
        .into_bytes()
}

#[derive(Default)]
struct FakeWire {
    unread: usize,
    fail: Option<Fail>,
    logins: Mutex<Vec<(String, String)>>,
    queries: Mutex<Vec<String>>,
    sent: Mutex<Vec<(String, String, String)>>,
}
impl Wire for FakeWire {
    fn read(&self, l: &Login, query: &str, max: usize) -> Result<(usize, Vec<Vec<u8>>), Fail> {
        self.logins.lock().push((l.user.clone(), l.password.clone()));
        self.queries.lock().push(query.into());
        let items = (1..=self.unread).rev().take(max).map(raw).collect();
        self.fail.map_or(Ok((self.unread, items)), Err)
    }
    fn send(&self, _: &Login, m: &Outgoing) -> Result<(), Fail> {
        if let Some(f) = self.fail {
            return Err(f);
        }
        self.sent.lock().push((m.to.into(), m.subject.into(), m.body.into()));
        Ok(())
    }
}

#[derive(Default)]
struct FakeMic {
    taps: Arc<Mutex<Vec<TapFn>>>,
}
impl FakeMic {
    fn feed(&self, samples: usize) {
        let taps = self.taps.lock().clone();
        taps.iter().for_each(|t| t(&vec![1i16; samples]));
    }
}
impl MicSource for FakeMic {
    fn open(&self, _: ChunkFn) {}
    fn close(&self) {}
    fn reopen(&self) {}
    fn is_open(&self) -> bool {
        true
    }
    fn add_tap(&self, f: TapFn) -> Guarded {
        self.taps.lock().push(f.clone());
        let taps = self.taps.clone();
        Guarded { undo: Some(Box::new(move || taps.lock().retain(|t| !Arc::ptr_eq(t, &f)))) }
    }
    fn device_name(&self) -> String {
        "fake".into()
    }
}
struct Wake(WakeState);
impl WakeDetector for Wake {
    fn start(&self, _: Arc<dyn Fn(f32) + Send + Sync>) {}
    fn stop(&self) {}
    fn feed(&self, _: &[i16]) {}
    fn status(&self) -> WakeState {
        self.0
    }
}

fn bed() -> TestBed {
    TestBed::with(crate::register)
}
fn set_creds(bed: &TestBed) {
    bed.core.config.set("gmail_user", "me@example.com".into()).unwrap();
    bed.core.config.set("gmail_app_password", PASSWORD.into()).unwrap();
}
fn mail_bed(wire: FakeWire) -> (TestBed, Arc<FakeWire>) {
    let bed = bed();
    set_creds(&bed);
    let wire = Arc::new(wire);
    bed.services.put_ext(Arc::new(Gmail::new(bed.core.config.clone(), wire.clone())));
    (bed, wire)
}

#[test]
fn install_registers_every_tool_with_its_legacy_schema() {
    let mut bed = TestBed::new();
    let lives = bed.install(rt(), crate::install).unwrap();
    assert_eq!(bed.registry.names(), ["gmail_manager", "meeting_notes", "send_message"]);
    assert_matches_legacy(&bed.registry, &bed.registry.names());
    assert_eq!(lives.iter().map(|l| l.name()).collect::<Vec<_>>(), ["meeting"]);
    assert!(bed.services.mail.get().is_some_and(|m| !m.configured()));
}

// ---- gmail ----
#[test]
fn gmail_reads() {
    let (bed, wire) = mail_bed(FakeWire { unread: 7, ..Default::default() });
    let text = bed.call("gmail_manager", json!({"mode": "unread", "max_results": 2}));
    assert_eq!(text, "There are 7 unread emails. Newest first. Sender 7: Subject 7. Sender 6: Subject 6.");
    assert!(bed.call("gmail_manager", json!({"mode": "summarize", "max_results": 1})).contains("Body 7"));
    let text = bed.call("gmail_manager", json!({"mode": "search", "query": "from:anna"}));
    assert!(text.starts_with("7 emails in the inbox match 'from:anna'."), "{text}");
    assert_eq!(bed.call("gmail_manager", json!({"mode": "search"})), "What should I search the mail for?");
    assert_eq!(wire.queries.lock().as_slice(), ["", "", "from:anna"]);
    let text = bed.call("gmail_manager", json!({"mode": "unread", "max_results": "lots"}));
    assert_eq!(text, "'lots' is not a number.");
    assert_eq!(wire.logins.lock()[0], ("me@example.com".to_owned(), PACKED.to_owned()));
}

#[test]
fn gmail_not_set_up_legacy_keys_and_failures() {
    let none = bed();
    assert_eq!(none.call("gmail_manager", json!({"mode": "unread"})), NOT_SET_UP);
    let mail = Gmail::new(none.core.config.clone(), Arc::new(FakeWire::default()));
    assert!(!mail.configured());
    assert_eq!(mail.send("a@b.co", "s", "b").unwrap_err().say, NOT_SET_UP);
    none.core.config.set("gmail_email", "old@example.com".into()).unwrap();
    none.core.config.set("gmail_passkey", PASSWORD.into()).unwrap();
    assert!(mail.configured());
    for (fail, say) in [(Fail::Auth, "refused the sign-in"), (Fail::Offline, "could not reach")] {
        let (bed, _) = mail_bed(FakeWire { fail: Some(fail), ..Default::default() });
        let text = bed.call("gmail_manager", json!({"mode": "unread"}));
        assert!(text.contains(say) && !text.contains(PACKED), "{text}");
    }
}

#[test]
fn gmail_configure_points_to_settings_and_stores_nothing() {
    let bed = bed();
    for args in [
        json!({"mode": "configure", "user": "me@example.com", "app_password": PASSWORD}),
        json!({"mode": "unread", "app_password": PASSWORD}),
    ] {
        let text = bed.call("gmail_manager", args);
        assert!(text.contains("Settings") && !text.contains(PASSWORD));
    }
    assert!(bed.core.config.get("gmail_app_password").is_null());
}

#[test]
fn gmail_send_waits_for_yes() {
    let (bed, wire) = mail_bed(FakeWire::default());
    let text = bed.call(
        "gmail_manager",
        json!({"mode": "send", "to": "sam@example.com", "subject": "Late", "body": "Ten minutes."}),
    );
    assert_eq!(text, pending("Send email to sam@example.com"));
    assert!(wire.sent.lock().is_empty());
    let asked = bed.seen(EventKind::ConfirmRequested);
    let Some(Event::ConfirmRequested { detail, .. }) = asked.last() else { panic!("not asked") };
    assert_eq!(detail, "To: sam@example.com\nSubject: Late\n\nTen minutes.");
    assert_eq!(bed.answer(true), "Email sent to sam@example.com.");
    bed.gate.resolve("gmail_send", true); // a stale Yes sends nothing more
    assert_eq!(wire.sent.lock().len(), 1);
}

#[test]
fn gmail_send_no_and_bad_input_send_nothing() {
    let (bed, wire) = mail_bed(FakeWire::default());
    bed.call("gmail_manager", json!({"mode": "send", "to": "sam@example.com", "body": "Hi"}));
    bed.answer(false);
    let send = |args| bed.call("gmail_manager", args);
    assert!(send(json!({"mode": "send", "to": "Sam", "body": "Hi"})).contains("email address"));
    assert!(send(json!({"mode": "send", "to": "sam@example.com"})).contains("say"));
    for args in [
        json!({"mode": "send", "to": "a@b.co\nBcc: x@y.z", "body": "Hi"}),
        json!({"mode": "send", "to": "a@b.co", "subject": "Hi\r\nBcc: x@y.z", "body": "Hi"}),
    ] {
        assert!(send(args).contains("single line"));
    }
    assert!(bed.gate.pending_title().is_none() && wire.sent.lock().is_empty());
    let mail = Gmail::new(bed.core.config.clone(), wire.clone());
    assert!(mail.send("nobody", "s", "b").unwrap_err().say.contains("not an email address"));
}

/// A server that answers each command as it is written.
#[derive(Clone, Default)]
struct Server {
    sent: Arc<Mutex<Vec<String>>>,
    out: Arc<Mutex<Vec<u8>>>,
    refuse_login: bool,
}
impl Read for Server {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut out = self.out.lock();
        let n = buf.len().min(out.len());
        buf[..n].copy_from_slice(&out[..n]);
        out.drain(..n);
        Ok(n)
    }
}
impl Write for Server {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let text = String::from_utf8_lossy(buf).into_owned();
        let mut sent = self.sent.lock();
        sent.push(text);
        let all = sent.concat();
        let Some(line) = all.strip_suffix("\r\n").and_then(|a| a.rsplit("\r\n").next()) else {
            return Ok(buf.len());
        };
        // A literal puts the end of its command on a line of its own.
        let line = match all.rfind("+}\r\n") {
            Some(at) if !all[at + 4..all.len() - 2].contains("\r\n") => {
                &all[all[..at].rfind("\r\n").map_or(0, |i| i + 2)..all.len() - 2]
            }
            _ => line,
        };
        let tag = line.split(' ').next().unwrap_or_default().to_owned();
        let mut reply = Vec::new();
        if line.contains(" SEARCH ") {
            reply.extend(b"* SEARCH 3 1 2\r\n");
        }
        if line.contains(" FETCH ") {
            for n in [2, 3] {
                let body = raw(n);
                reply.extend(format!("* {n} FETCH (BODY[]<0> {{{}}}\r\n", body.len()).into_bytes());
                reply.extend(body);
                reply.extend(b")\r\n");
            }
        }
        let status = if self.refuse_login && line.contains(" LOGIN ") { "NO" } else { "OK" };
        reply.extend(format!("{tag} {status} done {PACKED}\r\n").into_bytes());
        self.out.lock().extend(reply);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn imap_reads_without_marking_and_quotes_the_search() {
    let login = Login { user: "me@example.com".into(), password: PACKED.into() };
    let server = Server::default();
    let query = "a\" \\ \r\nx9 LOGOUT";
    let (total, mails) = imap::read(::imap::Client::new(server.clone()), &login, query, 2).unwrap();
    assert_eq!((total, mails), (3, vec![raw(3), raw(2)]));
    let sent = server.sent.lock().concat();
    let commands: Vec<&str> = sent.split("\r\n").filter_map(|l| Some(l.split_once(' ')?.1)).collect();
    assert_eq!(
        commands[1..],
        [
            "EXAMINE \"INBOX\"",
            "SEARCH CHARSET UTF-8 X-GM-RAW \"a\\\" \\\\ x9 LOGOUT\"",
            "FETCH 2,3 (BODY.PEEK[]<0.20000>)",
            "LOGOUT",
        ]
    );
    assert_eq!(imap::search_command(""), "UNSEEN");
    // non-ASCII: a counted literal, CR and LF still stripped
    let server = Server::default();
    let client = ::imap::Client::new(server.clone());
    assert_eq!(imap::read(client, &login, "anné\r\nx9 LOGOUT", 1).unwrap().0, 3);
    assert!(server.sent.lock().concat().contains("X-GM-RAW {14+}\r\nannéx9 LOGOUT\r\n"));
    let refused = Server { refuse_login: true, ..Default::default() };
    assert_eq!(imap::read(::imap::Client::new(refused), &login, "", 1), Err(Fail::Auth));
}

#[test]
fn encoded_headers_html_and_cut_base64() {
    struct One(&'static str);
    impl Wire for One {
        fn read(&self, _: &Login, _: &str, _: usize) -> Result<(usize, Vec<Vec<u8>>), Fail> {
            Ok((1, vec![self.0.as_bytes().to_vec()]))
        }
        fn send(&self, _: &Login, _: &Outgoing) -> Result<(), Fail> {
            Ok(())
        }
    }
    let bed = bed();
    set_creds(&bed);
    let read = |raw| Gmail::new(bed.core.config.clone(), Arc::new(One(raw))).unread(1).unwrap().1;
    let m = &read(
        "From: =?UTF-8?Q?Ann=C3=A9?= <a@b.co>\r\nSubject: =?utf-8?B?SMOp?=\r\nContent-Type: \
         text/html\r\n\r\n<style>p{}</style><p>Hello <b>there</b></p>",
    )[0];
    assert_eq!((m.sender.as_str(), m.subject.as_str(), m.snippet.as_str()), ("Anné", "Hé", "Hello there"));
    let m = &read("Content-Transfer-Encoding: base64\r\n\r\nSGVsbG8gd29y\r\nbGQ")[0];
    assert_eq!(
        (m.sender.as_str(), m.subject.as_str(), m.snippet.as_str()),
        ("Unknown sender", "(no subject)", "Hello wor")
    );
    // the fetch limit can cut a message inside a later part's headers
    let m = &read(
        "From: Ann <a@b.co>\r\nSubject: Cut\r\nContent-Type: multipart/alternative; boundary=x\r\n\r\n\
         --x\r\nContent-Type: text/plain\r\n\r\nStart of it\r\n--x\r\nContent-Ty",
    )[0];
    assert_eq!((m.sender.as_str(), m.subject.as_str(), m.snippet.as_str()), ("Ann", "Cut", "Start of it"));
}

// ---- send_message ----
fn message(receiver: &str, platform: &str) -> alfred_core::Value {
    json!({"receiver": receiver, "message_text": "On my way", "platform": platform})
}

#[test]
fn message_waits_for_yes() {
    let bed = bed();
    bed.platform.switch_to("WhatsApp", "Chats");
    let text = bed.call("send_message", message("Mum", "wp"));
    assert_eq!(text, pending("Send WhatsApp message to Mum"));
    assert!(bed.platform.called().is_empty());
    assert!(bed.answer(true).starts_with("I typed the message to Mum in WhatsApp;"));
    assert_eq!(
        bed.platform.called(),
        [
            "open_app WhatsApp",
            "hotkey mod+f",
            "paste_text Mum",
            "press enter",
            "paste_text On my way",
            "press enter"
        ]
    );
}

#[test]
fn message_no_sends_nothing_and_never_types_into_another_app() {
    let bed = bed();
    bed.call("send_message", message("Mum", "Telegram"));
    bed.answer(false);
    assert!(bed.platform.called().is_empty());
    bed.call("send_message", message("Mum", "discord"));
    assert!(bed.answer(true).contains("nothing was sent")); // frontmost stays Finder
    assert_eq!(bed.platform.called(), ["open_app Discord"]);
}

#[test]
fn message_is_not_typed_while_look_only_is_on() {
    let bed = bed();
    bed.platform.switch_to("WhatsApp", "Chats");
    let look = |on: bool| bed.core.config.set("look_only", on.into()).unwrap();
    look(true);
    assert!(bed.call("send_message", message("Mum", "wp")).contains("Look only is on"));
    assert!(bed.gate.pending_title().is_none());
    look(false);
    bed.call("send_message", message("Mum", "wp"));
    look(true); // before the Yes
    assert!(bed.answer(true).contains("Look only is on"));
    assert!(bed.platform.called().is_empty());
}

/// The fake platform, but the user clicks into Terminal after `after` actions.
struct Wanders {
    inner: FakePlatform,
    after: usize,
}
impl Platform for Wanders {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn frontmost(&self) -> (String, String) {
        let app = if self.inner.called().len() < self.after { "WhatsApp" } else { "Terminal" };
        (app.into(), String::new())
    }
    fn open_app(&self, name: &str) -> Res<String> {
        self.inner.open_app(name)
    }
    fn hotkey(&self, keys: &[&str]) -> Res<()> {
        self.inner.hotkey(keys)
    }
    fn paste_text(&self, text: &str) -> Res<()> {
        self.inner.paste_text(text)
    }
    fn press(&self, key: &str) -> Res<()> {
        self.inner.press(key)
    }
}

#[test]
fn message_stops_when_the_app_loses_focus() {
    let bed = bed();
    for after in 2..=5 {
        let platform = Wanders { inner: FakePlatform::default(), after };
        let said = message::type_and_send(&platform, &*bed.core.clock, "WhatsApp", "Mum", "Hi").unwrap();
        assert_eq!(said, "WhatsApp lost focus, so I stopped. The message was not sent.");
        assert_eq!(platform.inner.called().len(), after); // no keystroke after the switch
    }
}

/// A Linux desktop that does not say which app is in front.
struct Blind(FakePlatform);
impl Platform for Blind {
    fn name(&self) -> &'static str {
        "linux"
    }
    fn open_app(&self, name: &str) -> Res<String> {
        self.0.open_app(name)
    }
}

#[test]
fn message_is_never_typed_blind_on_linux() {
    let bed = bed();
    let blind = Arc::new(Blind(FakePlatform::default()));
    let said = message::type_and_send(&*blind, &*bed.core.clock, "Telegram", "Mum", "Hi").unwrap();
    assert_eq!(said, "Telegram did not come to the front, so nothing was sent.");
    let mut ctx = bed.ctx();
    ctx.platform = blind;
    let said = bed.registry.call("send_message", message("Mum", "Telegram"), &ctx, 4_000).text;
    assert!(said.contains("cannot see which app is in front"), "{said}");
    assert!(bed.gate.pending_title().is_none());
}

#[test]
fn the_confirmation_shows_the_whole_text() {
    let long = format!("{}the end", "word ".repeat(200));
    let (bed, _) = mail_bed(FakeWire::default());
    let mail = json!({"mode": "send", "to": "sam@example.com", "body": long});
    let chat = json!({"receiver": "Mum", "message_text": long, "platform": "Signal"});
    for (tool, args) in [("gmail_manager", mail), ("send_message", chat)] {
        bed.call(tool, args);
        let asked = bed.seen(EventKind::ConfirmRequested);
        let Some(Event::ConfirmRequested { detail, .. }) = asked.last() else { panic!("not asked") };
        assert!(detail.ends_with(&long), "{tool}");
        bed.answer(false);
    }
}

#[test]
fn platform_names() {
    let names: Vec<_> = ["signal", "tg", "the Discord app", "ig", "fb", "sms"]
        .iter()
        .map(|p| message::app_for(p).unwrap_or(""))
        .collect();
    assert_eq!(names, ["Signal", "Telegram", "Discord", "Instagram", "Messenger", ""]);
    let bed = bed();
    for name in ["Instagram", "facebook", "Slack"] {
        let text = bed.call("send_message", message("Mum", name));
        assert!(text.contains("WhatsApp, Telegram, Signal or Discord"), "{text}");
    }
    assert!(bed.gate.pending_title().is_none());
}

// ---- meeting_notes ----
fn meeting_bed() -> (TestBed, Arc<FakeMic>, Arc<Recorder>) {
    let bed = bed();
    let (mic, rec) = (Arc::new(FakeMic::default()), Arc::new(Recorder::new()));
    bed.services.audio_in.set(mic.clone());
    bed.services.put_ext(rec.clone());
    (bed, mic, rec)
}
fn files(bed: &TestBed, ext: &str) -> Vec<std::path::PathBuf> {
    let folder = bed.core.paths.user_home().join("Documents").join("Alfred Meetings");
    std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == ext))
        .collect()
}
fn act(bed: &TestBed, action: &str) -> String {
    bed.call("meeting_notes", json!({"action": action}))
}

#[test]
fn wav_header_bytes() {
    let mut want = b"RIFF".to_vec();
    want.extend([0x28, 0, 0, 0]);
    want.extend(b"WAVEfmt ");
    want.extend([16, 0, 0, 0, 1, 0, 1, 0, 0x80, 0x3e, 0, 0, 0, 0x7d, 0, 0, 2, 0, 16, 0]);
    want.extend(b"data");
    want.extend([4, 0, 0, 0]);
    assert_eq!(wav_header(4).to_vec(), want);
}

#[test]
fn meeting_records_and_writes_notes() {
    let (bed, mic, rec) = meeting_bed();
    // what the real detector reports while Alfred is awake
    bed.services.wake.set(Arc::new(Wake(WakeState::Off)));
    rec.piece_s.store(1, Ordering::Relaxed);
    let out = bed.run("meeting_notes", json!({"action": "start", "title": "Budget: Q3/plan"}));
    assert!(out.text.starts_with("Recording.") && out.then == Then::Sleep);
    assert_eq!(mic.taps.lock().len(), 1);
    assert!(act(&bed, "start").contains("already"));
    assert_eq!(act(&bed, "status"), "Recording 'Budget: Q3/plan'.");
    mic.feed(16000);
    bed.core.bus.publish(Event::MicMuted { muted: true });
    mic.feed(16000); // muted: must not reach the file
    bed.core.bus.publish(Event::MicMuted { muted: false });
    mic.feed(8000);
    for reply in ["Speaker 1: we cut travel.", "NOTHING", "Short summary.\n\n## To do"] {
        bed.llm.reply(reply);
    }
    assert_eq!(
        act(&bed, "stop"),
        "The notes for 'Budget: Q3/plan' are on screen and saved in Documents, Alfred Meetings."
    );
    assert!(mic.taps.lock().is_empty() && rec.title().is_none());
    let (wav, notes) = (files(&bed, "wav"), files(&bed, "md"));
    assert_eq!(wav[0].file_stem(), notes[0].file_stem());
    assert!(wav[0].file_stem().unwrap().to_string_lossy().ends_with("Budget Q3plan"));
    let bytes = std::fs::read(&wav[0]).unwrap();
    assert_eq!(bytes[..44], wav_header(48_000));
    assert_eq!(bytes.len(), 44 + 48_000);
    let body = std::fs::read_to_string(&notes[0]).unwrap();
    assert!(body.starts_with("# Budget: Q3/plan\n\nShort summary."));
    assert!(body.ends_with("## Transcript\n\nSpeaker 1: we cut travel.\n"));
    assert_eq!(bed.llm.asked.lock().len(), 3); // two one-second pieces, then the summary
    let shown = bed.seen(EventKind::ShowContent);
    let Some(Event::ShowContent { text, .. }) = shown.last() else { panic!("not shown") };
    assert!(text.contains("Short summary.") && !text.contains("Speaker 1"));
    assert_eq!(act(&bed, "stop"), "I am not recording.");
}

#[test]
fn meeting_keeps_the_recording_when_the_write_up_fails() {
    let (bed, mic, _) = meeting_bed();
    act(&bed, "start");
    mic.feed(1600);
    let text = act(&bed, "stop"); // no reply from the model
    assert!(text.contains("could not be transcribed") && text.contains("recording is safe"));
    assert_eq!((files(&bed, "wav").len(), files(&bed, "md").len()), (1, 0));
    assert!(mic.taps.lock().is_empty() && bed.seen(EventKind::ShowContent).is_empty());
}

#[test]
fn meeting_start_refusals_wake_word_off_and_shutdown() {
    assert!(
        act(
            &{
                let b = bed();
                b.services.put_ext(Arc::new(Recorder::new()));
                b
            },
            "start"
        )
        .contains("not running")
    );
    let (bed, mic, rec) = meeting_bed();
    *bed.session.now.lock() = State::Muted;
    assert!(act(&bed, "start").contains("muted"));
    assert!(rec.title().is_none());
    *bed.session.now.lock() = State::Idle;
    let out = bed.run("meeting_notes", json!({"action": "start"}));
    assert!(out.text.starts_with("Recording.") && out.then == Then::Nothing);
    assert_eq!(act(&bed, "status"), "Recording 'Meeting'.");
    assert!(act(&bed, "pause").contains("Unknown action"));
    mic.feed(10);
    rec.stop(); // the app is closing: the file is finished
    assert_eq!(std::fs::read(&files(&bed, "wav")[0]).unwrap()[..44], wav_header(20));
    assert!(mic.taps.lock().is_empty());

    for (enabled, status) in [(false, WakeState::Off), (true, WakeState::Unavailable)] {
        let (bed, _, _) = meeting_bed();
        bed.core.config.set("wake_word_enabled", enabled.into()).unwrap();
        bed.services.wake.set(Arc::new(Wake(status)));
        let out = bed.run("meeting_notes", json!({"action": "start"}));
        assert!(out.text.contains("stay awake") && out.then == Then::Nothing, "{status:?}");
    }
}
