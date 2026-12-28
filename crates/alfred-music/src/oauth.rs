//! Sign-in: authorization code with PKCE and state, answered on a loopback address.
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use alfred_core::{AlfredError, Res, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use url::{Url, form_urlencoded};

use crate::spotify::{Spotify, body};

const AUTH_URL: &str = "https://accounts.spotify.com/authorize";
const REDIRECT: &str = "http://127.0.0.1:8888/callback";
const SCOPES: &str = "user-modify-playback-state user-read-playback-state user-read-currently-playing \
                      streaming playlist-read-private app-remote-control";

type Answer = HashMap<String, String>;
/// Waits up to the given seconds for the browser to come back.
type Waiter = Box<dyn FnOnce(f64) -> Option<Answer>>;

/// (verifier, S256 challenge) as RFC 7636 wants them.
fn pkce() -> (String, String) {
    let verifier = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 64]>());
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

/// (port, path) of a redirect URI, which must point at this machine.
fn local(redirect: &str) -> Res<(u16, String)> {
    let url = Url::parse(redirect)
        .ok()
        .filter(|u| u.scheme() == "http" && matches!(u.host_str(), Some("127.0.0.1" | "localhost")));
    match url {
        Some(u) => Ok((u.port_or_known_default().unwrap_or(80), u.path().to_owned())),
        None => bail!(
            "The Spotify redirect address must be on this computer, for example http://127.0.0.1:8888/callback."
        ),
    }
}

fn bind(redirect: &str) -> Res<Waiter> {
    let (port, path) = local(redirect)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map_err(|_| {
        AlfredError::user(format!("Port {port} is busy, so the Spotify sign-in could not start."))
    })?;
    Ok(Box::new(move |timeout_s| serve(listener, &path, timeout_s)))
}

/// Serves until the callback path is asked for or the time is up. The port closes either way.
fn serve(listener: TcpListener, path: &str, timeout_s: f64) -> Option<Answer> {
    let address = listener.local_addr().ok()?;
    let over = Arc::new(AtomicBool::new(false));
    // accept() has no time limit: a watchdog knocks on the door when the time is up.
    let (done, finished) = mpsc::channel::<()>();
    let expired = over.clone();
    let limit = Duration::try_from_secs_f64(timeout_s).unwrap_or(Duration::from_secs(120));
    std::thread::spawn(move || {
        if finished.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
            expired.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect(address);
        }
    });
    let answer = loop {
        let Ok((stream, _)) = listener.accept() else { break None };
        if over.load(Ordering::SeqCst) {
            break None;
        }
        // a browser may ask for /favicon.ico first: only the callback path ends the wait
        if let Some(found) = answer(stream, path) {
            break Some(found);
        }
    };
    drop(done);
    answer
}

/// Answers one request. Nothing is logged: the request line holds the authorization code.
fn answer(stream: TcpStream, path: &str) -> Option<Answer> {
    let limit = Some(Duration::from_secs(2));
    stream.set_read_timeout(limit).ok()?;
    stream.set_write_timeout(limit).ok()?;
    let mut reader = BufReader::new((&stream).take(16_384));
    let mut first = String::new();
    reader.read_line(&mut first).ok()?;
    let mut line = String::new();
    // drain the headers, or closing would reset the connection before the page arrives
    while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
        line.clear();
    }
    let target = first.split_whitespace().nth(1)?;
    let (asked, query) = target.split_once('?').unwrap_or((target, ""));
    let hit = asked == path;
    let (status, page) = if hit {
        ("200 OK", "<html><body>Spotify sign-in received. You can close this tab.</body></html>")
    } else {
        ("404 Not Found", "")
    };
    let _ = write!(
        &stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{page}",
        page.len()
    );
    hit.then(|| form_urlencoded::parse(query.as_bytes()).into_owned().collect())
}

impl Spotify {
    /// Sign-in in the user's browser. Blocks until it comes back or two minutes pass, so it
    /// runs on a worker. Returns a sentence.
    pub fn connect(&self) -> Res<String> {
        self.connect_with(120.0, bind)
    }

    /// `prepare` takes the redirect address and listens before the browser is opened.
    fn connect_with(&self, timeout_s: f64, prepare: impl FnOnce(&str) -> Res<Waiter>) -> Res<String> {
        let client_id = self.creds().0;
        if client_id.is_empty() {
            bail!("Add your Spotify client ID in Settings, Connections first.");
        }
        let mut redirect = self.core.config.str("spotify_redirect_uri");
        if redirect.is_empty() {
            redirect = REDIRECT.into();
        }
        local(&redirect)?;
        let (verifier, challenge) = pkce();
        let state = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 24]>());
        let query = form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("client_id", client_id.as_str()),
                ("response_type", "code"),
                ("redirect_uri", &redirect),
                ("scope", SCOPES),
                ("state", &state),
                ("code_challenge_method", "S256"),
                ("code_challenge", &challenge),
            ])
            .finish();
        let wait = prepare(&redirect)?;
        self.platform.open_url(&format!("{AUTH_URL}?{query}"), "")?;
        let Some(back) = wait(timeout_s) else { bail!("The Spotify sign-in timed out.") };
        let field = |k: &str| back.get(k).map_or("", String::as_str);
        if field("state") != state {
            bail!("The Spotify sign-in failed a security check. Try again.");
        }
        if field("code").is_empty() {
            bail!("The Spotify sign-in was cancelled.");
        }
        let form = [
            ("grant_type", "authorization_code"),
            ("code", field("code")),
            ("redirect_uri", &redirect),
            ("client_id", &client_id),
            ("code_verifier", &verifier),
        ];
        let reply = self.grant(&form, "")?;
        let data = if reply.status == 200 { body(&reply) } else { Default::default() };
        let has = |k: &str| data[k].as_str().is_some_and(|v| !v.is_empty());
        if !has("refresh_token") || !has("access_token") {
            bail!("Spotify did not accept the sign-in.");
        }
        self.adopt(&data)?;
        self.core.cache.invalidate("spotify:");
        log::info!("spotify connected");
        Ok("Spotify is connected.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spotify::tests::{REFRESH, bed};
    use alfred_core::json;
    use alfred_core::net::Body;
    use alfred_core::testkit::{FakePlatform, TestBed};

    /// The parameters of the address the browser was sent to.
    fn opened(platform: &FakePlatform) -> Answer {
        let call = platform.called().pop().unwrap();
        let url = Url::parse(call.strip_prefix("open_url ").unwrap()).unwrap();
        assert!(url.as_str().starts_with(AUTH_URL));
        url.query_pairs().into_owned().collect()
    }

    /// A browser that comes back with `pairs`; "STATE" stands for the real state.
    fn browser(
        bed: &TestBed,
        pairs: Option<&'static [(&'static str, &'static str)]>,
    ) -> impl FnOnce(&str) -> Res<Waiter> {
        let platform = bed.platform.clone();
        move |redirect| {
            assert_eq!(redirect, REDIRECT);
            Ok(Box::new(move |timeout_s| {
                assert_eq!(timeout_s, 120.0);
                let state = opened(&platform)["state"].clone();
                pairs.map(|p| {
                    let real = |v: &str| if v == "STATE" { state.clone() } else { v.into() };
                    p.iter().map(|(k, v)| (k.to_string(), real(v))).collect()
                })
            }))
        }
    }

    #[test]
    fn pkce_challenge_is_the_s256_of_the_verifier() {
        let (verifier, challenge) = pkce();
        assert_eq!(challenge, URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())));
        assert!((43..=128).contains(&verifier.len()));
        assert_ne!(pkce().0, verifier);
    }

    #[test]
    fn connect_uses_pkce_and_state_and_saves_the_tokens() {
        let (bed, sp) = bed();
        bed.net.on_json(
            "api/token",
            json!({"access_token": "made-up-access-token-0009", "refresh_token": "made-up-refresh-token-0009",
                   "expires_in": 3600}),
        );
        let said =
            sp.connect_with(120.0, browser(&bed, Some(&[("code", "made-up-code"), ("state", "STATE")])));
        assert_eq!(said.unwrap(), "Spotify is connected.");
        let asked = opened(&bed.platform);
        assert_eq!(
            (asked["response_type"].as_str(), asked["code_challenge_method"].as_str()),
            ("code", "S256")
        );
        assert!(asked["scope"].contains("playlist-read-private"));
        let exchange = bed.net.sent.lock().last().cloned().unwrap();
        assert!(exchange.headers.is_empty());
        let Body::Form(form) = exchange.body else { panic!("not a form") };
        let form: Answer = form.into_iter().collect();
        assert_eq!(
            (form["grant_type"].as_str(), form["code"].as_str()),
            ("authorization_code", "made-up-code")
        );
        assert!(!form.values().any(|v| v == "made-up-shh"));
        assert_eq!(
            URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_bytes())),
            asked["code_challenge"]
        );
        assert_eq!(bed.core.config.str("spotify_refresh_token"), "made-up-refresh-token-0009");
        bed.net.on_json("/me/player/devices", json!({"devices": []}));
        sp.devices().unwrap();
        let grants = bed.net.sent.lock().iter().filter(|r| r.url.contains("api/token")).count();
        assert_eq!(grants, 1); // the new access token is already cached
    }

    #[test]
    fn connect_rejects_a_bad_answer_and_keeps_the_old_token() {
        type Back = Option<&'static [(&'static str, &'static str)]>;
        let cases: [(Back, &str); 4] = [
            (Some(&[("code", "c"), ("state", "forged")]), "security check"),
            (Some(&[("code", "c")]), "security check"),
            (None, "timed out"),
            (Some(&[("error", "access_denied"), ("state", "STATE")]), "cancelled"),
        ];
        for (answer, words) in cases {
            let (bed, sp) = bed();
            let error = sp.connect_with(120.0, browser(&bed, answer)).unwrap_err();
            assert!(error.say.contains(words), "{}", error.say);
            assert!(bed.net.sent.lock().is_empty());
            assert_eq!(bed.core.config.str("spotify_refresh_token"), REFRESH);
        }
        let (bed, sp) = bed();
        bed.net.on_bytes("api/token", 400, br#"{"error": "invalid_grant"}"#);
        let error = sp.connect_with(120.0, browser(&bed, Some(&[("code", "c"), ("state", "STATE")])));
        assert!(error.unwrap_err().say.contains("did not accept"));
        assert_eq!(bed.core.config.str("spotify_refresh_token"), REFRESH);
    }

    #[test]
    fn connect_needs_a_client_id_and_a_local_redirect() {
        let (bed, sp) = bed();
        bed.core.config.set("spotify_redirect_uri", "https://example.com/callback".into()).unwrap();
        assert!(sp.connect().unwrap_err().say.contains("must be on this computer"));
        bed.core.config.remove("spotify_client_id").unwrap();
        assert!(sp.connect().unwrap_err().say.contains("client ID"));
        assert!(bed.platform.called().is_empty());
    }

    fn ask(port: u16, target: &str) -> String {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        write!(stream, "GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        reply
    }

    #[test]
    fn the_listener_takes_only_the_callback_path() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || serve(listener, "/callback", 20.0));
        assert!(ask(port, "/favicon.ico").starts_with("HTTP/1.1 404"));
        let page = ask(port, "/callback?code=made-up%20code&state=s1");
        assert!(
            page.starts_with("HTTP/1.1 200") && page.contains("close this tab") && !page.contains("made-up")
        );
        let got = server.join().unwrap().unwrap();
        assert_eq!((got["code"].as_str(), got["state"].as_str()), ("made-up code", "s1"));
    }

    #[test]
    fn the_listener_gives_up_and_a_busy_port_is_a_sentence() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let busy = bind(&format!("http://127.0.0.1:{port}/callback")).err().unwrap();
        assert_eq!(busy.say, format!("Port {port} is busy, so the Spotify sign-in could not start."));
        assert_eq!(serve(listener, "/callback", 0.02), None);
    }
}
