//! Reading mail.
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use imap::{Client, Error, Session};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

use crate::gmail::{Fail, Login};

const HOST: &str = "imap.gmail.com";
const TIMEOUT: Duration = Duration::from_secs(15);
/// Only each message's start (whole messages took 6-30 s); PEEK marks nothing read.
const PEEK: &str = "(BODY.PEEK[]<0.20000>)";

type Tls = StreamOwned<ClientConnection, TcpStream>;

/// Our own socket, because the imap crate's builder has no timeouts.
#[allow(deprecated)] // ring::default_provider
pub fn connect() -> Result<Client<Tls>, Fail> {
    alfred_core::net::init_tls();
    let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let config = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|_| Fail::Offline)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = HOST.try_into().map_err(|_| Fail::Offline)?;
    let tls = ClientConnection::new(Arc::new(config), name).map_err(|_| Fail::Offline)?;
    let tcp = (HOST, 993)
        .to_socket_addrs()
        .map_err(|_| Fail::Offline)?
        .find_map(|a| TcpStream::connect_timeout(&a, TIMEOUT).ok())
        .ok_or(Fail::Offline)?;
    tcp.set_read_timeout(Some(TIMEOUT))?;
    tcp.set_write_timeout(Some(TIMEOUT))?;
    let mut client = Client::new(StreamOwned::new(tls, tcp));
    client.read_greeting().map_err(|_| Fail::Offline)?;
    Ok(client)
}

impl From<std::io::Error> for Fail {
    fn from(_: std::io::Error) -> Self {
        Fail::Offline
    }
}

fn fail(e: Error) -> Fail {
    match e {
        Error::Io(_) | Error::ConnectionLost | Error::Bye(_) => Fail::Offline,
        _ => Fail::Request,
    }
}

/// The text is one quoted string or one counted literal, so it cannot end the command or
/// start another.
pub fn search_command(query: &str) -> String {
    if query.is_empty() {
        return "UNSEEN".into();
    }
    let clean: String = query.chars().filter(|c| !c.is_control()).collect();
    // IMAP quoted strings are ASCII only. Gmail advertises LITERAL-, so no round trip is needed.
    if !clean.is_ascii() {
        return format!("CHARSET UTF-8 X-GM-RAW {{{}+}}\r\n{clean}", clean.len());
    }
    let quoted = clean.replace('\\', "\\\\").replace('"', "\\\"");
    format!("CHARSET UTF-8 X-GM-RAW \"{quoted}\"")
}

pub fn read<S: Read + Write>(
    client: Client<S>,
    login: &Login,
    query: &str,
    max: usize,
) -> Result<(usize, Vec<Vec<u8>>), Fail> {
    let mut session = client.login(&login.user, &login.password).map_err(|(e, _)| match e {
        Error::No(_) | Error::Bad(_) | Error::Validate(_) => Fail::Auth,
        _ => Fail::Offline,
    })?;
    let out = inbox(&mut session, query, max);
    let _ = session.logout(); // already gone: nothing to tell the user
    out
}

fn inbox<S: Read + Write>(
    session: &mut Session<S>,
    query: &str,
    max: usize,
) -> Result<(usize, Vec<Vec<u8>>), Fail> {
    session.examine("INBOX").map_err(fail)?; // read-only
    let mut ids: Vec<u32> = session.search(search_command(query)).map_err(fail)?.into_iter().collect();
    ids.sort_unstable();
    let total = ids.len();
    let newest: Vec<String> = ids.iter().rev().take(max).rev().map(ToString::to_string).collect();
    if newest.is_empty() {
        return Ok((total, vec![]));
    }
    let fetched = session.fetch(newest.join(","), PEEK).map_err(fail)?;
    let mut found: Vec<(u32, Vec<u8>)> =
        fetched.iter().filter_map(|f| Some((f.message, f.body()?.to_vec()))).collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    Ok((total, found.into_iter().map(|f| f.1).collect()))
}
