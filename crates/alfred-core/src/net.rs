//! Blocking HTTP for tool and worker threads. Never call it from async code.
use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

use reqwest::blocking::Client;
use serde_json::Value;
use url::{Url, form_urlencoded};

use crate::{AlfredError, Res};

pub const UA: &str = "Alfred/12 (personal assistant)";

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Body {
    #[default]
    None,
    Json(Value),
    Form(Vec<(String, String)>),
    Raw(Vec<u8>, String), // bytes, content type
}
#[derive(Debug, Clone, PartialEq)]
pub struct Req {
    pub method: String,
    pub url: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: Body,
    pub timeout_s: f64,   // default 8
    pub max_bytes: usize, // default 20_000_000
    pub follow: bool,     // redirects, at most 10; default true
}
impl Req {
    pub fn new(method: &str, url: impl Into<String>) -> Self {
        Self {
            method: method.to_uppercase(),
            url: url.into(),
            query: vec![],
            headers: vec![],
            body: Body::None,
            timeout_s: 8.0,
            max_bytes: 20_000_000,
            follow: true,
        }
    }
    pub fn get(url: impl Into<String>) -> Self {
        Self::new("GET", url)
    }
    pub fn post(url: impl Into<String>) -> Self {
        Self::new("POST", url)
    }
    pub fn query(mut self, k: &str, v: impl ToString) -> Self {
        self.query.push((k.into(), v.to_string()));
        self
    }
    pub fn header(mut self, k: &str, v: impl ToString) -> Self {
        self.headers.push((k.into(), v.to_string()));
        self
    }
    pub fn json(mut self, v: Value) -> Self {
        self.body = Body::Json(v);
        self
    }
    pub fn form(mut self, k: &str, v: impl ToString) -> Self {
        let pair = (k.to_owned(), v.to_string());
        match &mut self.body {
            Body::Form(f) => f.push(pair),
            b => *b = Body::Form(vec![pair]),
        }
        self
    }
    pub fn raw(mut self, bytes: Vec<u8>, mime: &str) -> Self {
        self.body = Body::Raw(bytes, mime.into());
        self
    }
    pub fn timeout(mut self, s: f64) -> Self {
        self.timeout_s = s;
        self
    }
    pub fn max_bytes(mut self, n: usize) -> Self {
        self.max_bytes = n;
        self
    }
    /// A redirect is the answer, for a caller that must look at where it leads.
    pub fn no_redirects(mut self) -> Self {
        self.follow = false;
        self
    }
    /// Host for error texts: "open.er-api.com".
    pub fn host(&self) -> String {
        url::Url::parse(&self.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_else(|| "that address".into())
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Resp {
    pub status: u16,
    pub body: Vec<u8>,
    pub headers: Vec<(String, String)>,
}
impl Resp {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

pub trait Net: Send + Sync {
    /// Ok for every status. Err only when the host cannot be reached
    /// ("I could not reach <host>.") or the body is too large
    /// ("The file from <host> is too large."). Follows at most 10 redirects, none after no_redirects().
    fn send(&self, req: &Req) -> Res<Resp>;
}
impl dyn Net {
    /// Err "<host> answered <status>." for a status of 400 or more.
    pub fn ok(&self, req: &Req) -> Res<Resp> {
        let r = self.send(req)?;
        if r.status >= 400 {
            return Err(AlfredError::user(format!("{} answered {}.", req.host(), r.status)));
        }
        Ok(r)
    }
    /// ok() plus parsing; Err "<host> sent an answer I could not read.". Empty body = Null.
    pub fn json(&self, req: &Req) -> Res<Value> {
        let r = self.ok(req)?;
        if r.body.is_empty() {
            return Ok(Value::Null);
        }
        r.json().ok_or_else(|| AlfredError::user(format!("{} sent an answer I could not read.", req.host())))
    }
    pub fn text(&self, req: &Req) -> Res<String> {
        Ok(self.ok(req)?.text())
    }
    pub fn bytes(&self, req: &Req) -> Res<Vec<u8>> {
        Ok(self.ok(req)?.body)
    }
}

/// Installs rustls' ring provider for the process. Idempotent. Every constructor that opens
/// TLS (RealNet, the live link, IMAP, SMTP, the phone server) calls it first.
#[allow(deprecated)] // the aws-lc default adds a C build for post-quantum ciphers we do not need
pub fn init_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Two reqwest::blocking::Clients, built on first use: how redirects are taken belongs to the client.
#[derive(Default)]
pub struct RealNet {
    client: OnceLock<Client>,
    still: OnceLock<Client>,
}
impl RealNet {
    pub fn new() -> Self {
        Self::default()
    }
    fn client(&self, follow: bool) -> reqwest::Result<&Client> {
        use reqwest::redirect::Policy;
        let (slot, redirects) =
            if follow { (&self.client, Policy::limited(10)) } else { (&self.still, Policy::none()) };
        if let Some(c) = slot.get() {
            return Ok(c);
        }
        init_tls();
        let made = Client::builder().user_agent(UA).redirect(redirects).build()?;
        Ok(slot.get_or_init(|| made))
    }
    fn exchange(&self, req: &Req, url: Url) -> Result<Resp, Box<dyn std::error::Error>> {
        let timeout = Duration::try_from_secs_f64(req.timeout_s).unwrap_or(Duration::from_secs(8));
        let mut out = self.client(req.follow)?.request(req.method.parse()?, url).timeout(timeout);
        let has_type = req.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
        let body = match &req.body {
            Body::None => None,
            Body::Json(v) => Some((serde_json::to_vec(v)?, "application/json")),
            Body::Form(pairs) => {
                let form = form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish();
                Some((form.into_bytes(), "application/x-www-form-urlencoded"))
            }
            Body::Raw(bytes, mime) => Some((bytes.clone(), mime.as_str())),
        };
        if let Some((bytes, mime)) = body {
            out = out.body(bytes);
            if !has_type {
                out = out.header("content-type", mime);
            }
        }
        for (k, v) in &req.headers {
            out = out.header(k, v);
        }
        let reply = out.send()?;
        let status = reply.status().as_u16();
        let text = |v: &reqwest::header::HeaderValue| String::from_utf8_lossy(v.as_bytes()).into_owned();
        let headers = reply.headers().iter().map(|(k, v)| (k.to_string(), text(v))).collect();
        let mut body = vec![];
        reply.take((req.max_bytes as u64).saturating_add(1)).read_to_end(&mut body)?;
        Ok(Resp { status, body, headers })
    }
}
impl Net for RealNet {
    fn send(&self, req: &Req) -> Res<Resp> {
        // Only the host is ever spoken or logged: a full URL can carry a key.
        let lost = || AlfredError::user(format!("I could not reach {}.", req.host()));
        let mut url = Url::parse(&req.url).map_err(|_| lost())?;
        if !req.query.is_empty() {
            url.query_pairs_mut().extend_pairs(&req.query);
        }
        let reply = self.exchange(req, url).map_err(|_| {
            log::warn!("no answer from {}", req.host());
            lost()
        })?;
        if reply.body.len() > req.max_bytes {
            return Err(AlfredError::user(format!("The file from {} is too large.", req.host())));
        }
        Ok(reply)
    }
}

/// Percent-encodes one query value or path segment.
pub fn quote(text: &str) -> String {
    let keep = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    text.bytes().map(|b| if keep(b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::FakeNet;
    use serde_json::json;
    use std::io::Write;
    use std::net::TcpListener;

    /// Serves the given raw answers on 127.0.0.1, one connection each, and returns the requests.
    fn server(answers: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = vec![];
            for answer in answers {
                let (mut s, _) = listener.accept().unwrap();
                let (mut got, mut buf) = (String::new(), [0; 4096]);
                let complete = |t: &str| {
                    let Some((head, body)) = t.split_once("\r\n\r\n") else { return false };
                    let len = head.lines().find_map(|l| l.strip_prefix("content-length: "));
                    body.len() >= len.map_or(0, |l| l.parse().unwrap())
                };
                while !complete(&got) {
                    let n = s.read(&mut buf).unwrap();
                    got += &String::from_utf8_lossy(&buf[..n]);
                }
                s.write_all(answer.as_bytes()).unwrap();
                seen.push(got);
            }
            seen
        });
        (base, handle)
    }
    fn answer(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nX-A: b\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn sends_what_was_asked_and_reads_the_answer() {
        let moved = "HTTP/1.1 302 Found\r\nLocation: /end\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (base, requests) = server(vec![
            answer("200 OK", "hi"),
            answer("503 Busy", "down"),
            answer("200 OK", "{}"),
            moved.into(),
            answer("200 OK", "end"),
            answer("200 OK", "123456"),
            moved.into(),
        ]);
        let real = RealNet::new();
        let net: &dyn Net = &real;
        let r = net.send(&Req::get(format!("{base}/p?a=1")).query("q", "x y&z").header("X-K", 7)).unwrap();
        assert_eq!((r.status, r.text().as_str()), (200, "hi"));
        assert!(r.headers.contains(&("x-a".into(), "b".into())));
        let e = net.json(&Req::post(&base).json(json!({"a": [1]}))).unwrap_err();
        assert_eq!(e.say, "127.0.0.1 answered 503.");
        net.ok(&Req::post(&base).form("a", "1 2").form("b", "ü")).unwrap();
        assert_eq!(net.text(&Req::get(format!("{base}/start"))).unwrap(), "end");
        let e = net.bytes(&Req::get(&base).max_bytes(5)).unwrap_err();
        assert_eq!(e.say, "The file from 127.0.0.1 is too large.");
        let r = net.send(&Req::get(&base).no_redirects()).unwrap();
        assert!(r.status == 302 && r.headers.contains(&("location".into(), "/end".into())));
        let seen = requests.join().unwrap();
        assert!(seen[0].starts_with("GET /p?a=1&q=x+y%26z HTTP/1.1\r\n") && seen[0].contains("x-k: 7"));
        assert!(seen[0].contains(&format!("user-agent: {UA}")));
        assert!(seen[1].contains("content-type: application/json") && seen[1].ends_with("{\"a\":[1]}"));
        assert!(seen[2].contains("x-www-form-urlencoded") && seen[2].ends_with("a=1+2&b=%C3%BC"));
        assert!(seen[4].starts_with("GET /end "));
    }

    #[test]
    fn errors_name_only_the_host() {
        let net = RealNet::new();
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port(); // closed again
        let e = net.send(&Req::get(format!("http://127.0.0.1:{port}/?key=hunter2"))).unwrap_err();
        assert_eq!(e, AlfredError::user("I could not reach 127.0.0.1."));
        let e = net.send(&Req::get("not a url")).unwrap_err();
        assert_eq!(e.say, "I could not reach that address.");
        let fake = FakeNet::default();
        fake.on_text("x.test", "<html>");
        let fake: &dyn Net = &fake;
        let e = fake.json(&Req::get("https://x.test/a")).unwrap_err();
        assert_eq!(e.say, "x.test sent an answer I could not read.");
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("a b/ü&~"), "a%20b%2F%C3%BC%26~");
    }
}
