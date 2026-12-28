//! The Mail service and gmail_manager.
use std::sync::Arc;

use alfred_core::config::Config;
use alfred_core::services::{Mail, MailItem};
use alfred_core::tool::{Args, Scheduling, Tool, ToolCtx, integer, string};
use alfred_core::{Registry, Res, bail, user};
use base64::Engine;
use mailparse::{MailHeaderMap, ParsedMail, body::Body};

use crate::{imap, smtp};

/// First name is the one Settings writes; the rest are legacy spellings, read only.
const USER_KEYS: [&str; 4] = ["gmail_user", "gmail_email", "email", "user_email"];
const PASSWORD_KEYS: [&str; 5] =
    ["gmail_app_password", "gmail_passkey", "gmail_password", "app_password", "passkey"];
pub const NOT_SET_UP: &str =
    "Gmail is not set up. Add the address and an app password in Settings, Connections.";
const BY_VOICE: &str = "I do not take passwords by voice. Open Settings, Connections, and enter \
                        the address and a Google app password there.";

/// Deliberately carries no text: a server reply may quote the login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fail {
    Auth,
    Offline,
    /// IMAP refused the request.
    Request,
    /// SMTP refused the recipient.
    Recipient,
    /// SMTP refused the mail.
    Rejected,
}

pub struct Login {
    pub user: String,
    pub password: String,
}

pub struct Outgoing<'a> {
    pub to: &'a str,
    pub subject: &'a str,
    pub body: &'a str,
}

/// The network side of Gmail: one short connection per call.
pub trait Wire: Send + Sync {
    /// (matches, the newest `max` raw messages, newest first). An empty query means unread.
    fn read(&self, login: &Login, query: &str, max: usize) -> Result<(usize, Vec<Vec<u8>>), Fail>;
    fn send(&self, login: &Login, mail: &Outgoing) -> Result<(), Fail>;
}

pub struct Google;
impl Wire for Google {
    fn read(&self, login: &Login, query: &str, max: usize) -> Result<(usize, Vec<Vec<u8>>), Fail> {
        imap::read(imap::connect()?, login, query, max)
    }
    fn send(&self, login: &Login, mail: &Outgoing) -> Result<(), Fail> {
        smtp::send(login, mail)
    }
}

pub struct Gmail {
    config: Arc<Config>,
    wire: Arc<dyn Wire>,
}

fn explain(fail: Fail, to: &str) -> alfred_core::AlfredError {
    if fail == Fail::Auth {
        log::warn!("gmail sign-in refused");
    }
    match fail {
        Fail::Auth => {
            user!("Gmail refused the sign-in. Check the address and app password in Settings, Connections.")
        }
        Fail::Offline => user!("I could not reach Gmail. Check the internet connection."),
        Fail::Request => user!("Gmail did not accept that request."),
        Fail::Recipient => user!("Gmail refused the address {to}."),
        Fail::Rejected => user!("Gmail did not accept the email."),
    }
}

impl Gmail {
    pub fn new(config: Arc<Config>, wire: Arc<dyn Wire>) -> Self {
        Self { config, wire }
    }

    fn login(&self) -> Res<Login> {
        let first = |keys: &[&str]| {
            keys.iter()
                .find_map(|k| self.config.get(k).as_str().filter(|v| !v.is_empty()).map(str::to_owned))
                .unwrap_or_default()
        };
        let user = first(&USER_KEYS).trim().to_owned();
        // Google shows the password in groups of four.
        let password: String = first(&PASSWORD_KEYS).split_whitespace().collect();
        if user.is_empty() || password.is_empty() {
            bail!("{NOT_SET_UP}");
        }
        Ok(Login { user, password })
    }

    fn read(&self, query: &str, max: usize) -> Res<(usize, Vec<MailItem>)> {
        let login = self.login()?;
        let (total, raw) = self.wire.read(&login, query, max).map_err(|f| explain(f, ""))?;
        Ok((total, raw.iter().map(|r| item(r)).collect()))
    }

    /// (how many inbox messages match the Gmail query, the newest `max`).
    pub fn search(&self, query: &str, max: usize) -> Res<(usize, Vec<MailItem>)> {
        if query.trim().is_empty() {
            bail!("What should I search the mail for?");
        }
        self.read(query.trim(), max)
    }

    /// A plain-text mail; Ok is a sentence.
    pub fn send(&self, to: &str, subject: &str, body: &str) -> Res<String> {
        let login = self.login()?;
        let to = to.trim();
        if !smtp::is_address(to) {
            bail!("'{to}' is not an email address.");
        }
        let subject = subject.split_whitespace().collect::<Vec<_>>().join(" ");
        let subject = if subject.is_empty() { "Message from Alfred" } else { &subject };
        let mail = Outgoing { to, subject, body: body.trim() };
        self.wire.send(&login, &mail).map_err(|f| explain(f, to))?;
        Ok(format!("Email sent to {to}."))
    }
}

impl Mail for Gmail {
    fn configured(&self) -> bool {
        self.login().is_ok()
    }
    fn unread(&self, max_count: usize) -> Res<(usize, Vec<MailItem>)> {
        self.read("", max_count)
    }
}

// ---- reading a message ----
fn item(raw: &[u8]) -> MailItem {
    let parsed = mailparse::parse_mail(raw).ok();
    let header = |name: &str| {
        let value = parsed.as_ref().and_then(|p| p.headers.get_first_value(name));
        value.unwrap_or_default().trim().to_owned()
    };
    let from = header("From");
    let name = from.split('<').next().unwrap_or("").trim().trim_matches('"');
    let sender = if !name.is_empty() {
        name.to_owned()
    } else if !from.is_empty() {
        from.clone()
    } else {
        "Unknown sender".to_owned()
    };
    let subject = header("Subject");
    MailItem {
        sender,
        subject: if subject.is_empty() { "(no subject)".to_owned() } else { subject },
        snippet: parsed.as_ref().map(snippet).unwrap_or_default(),
    }
}

/// The first part of a type that is not an attachment.
fn find<'a, 'b>(mail: &'b ParsedMail<'a>, mime: &str) -> Option<&'b ParsedMail<'a>> {
    let attached = mail.get_content_disposition().disposition == mailparse::DispositionType::Attachment;
    if mail.ctype.mimetype.eq_ignore_ascii_case(mime) && !attached {
        return Some(mail);
    }
    mail.subparts.iter().find_map(|p| find(p, mime))
}

fn decoded(part: &ParsedMail) -> String {
    if let Ok(text) = part.get_body() {
        return text;
    }
    // Only the start of a message is fetched, so base64 may stop in the middle of a group.
    let Body::Base64(body) = part.get_body_encoded() else { return String::new() };
    let mut packed: Vec<u8> = body.get_raw().iter().copied().filter(|b| !b.is_ascii_whitespace()).collect();
    packed.truncate(packed.len() / 4 * 4);
    let bytes = base64::engine::general_purpose::STANDARD.decode(packed).unwrap_or_default();
    // shortcut: a cut part is read as UTF-8 whatever its charset, decode it if that shows.
    String::from_utf8_lossy(&bytes).into_owned()
}

fn html_text(html: &str) -> String {
    let doc = scraper::Html::parse_document(html);
    let mut out = String::new();
    for node in doc.tree.root().descendants() {
        let Some(text) = node.value().as_text() else { continue };
        let hidden = node
            .parent()
            .and_then(|p| p.value().as_element().map(|e| matches!(e.name(), "script" | "style" | "title")))
            .unwrap_or(false);
        if !hidden {
            out.push_str(text);
            out.push(' ');
        }
    }
    out
}

fn snippet(mail: &ParsedMail) -> String {
    let text = match (find(mail, "text/plain"), find(mail, "text/html")) {
        (Some(p), _) => decoded(p),
        (None, Some(p)) => html_text(&decoded(p)),
        (None, None) => return String::new(),
    };
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(240) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text,
    }
}

// ---- gmail_manager ----
fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

fn lines(items: &[MailItem], snippets: bool) -> String {
    items
        .iter()
        .map(|m| {
            let mut line = format!("{}: {}.", m.sender, m.subject);
            if snippets && !m.snippet.is_empty() {
                line.push(' ');
                line.extend(m.snippet.chars().take(120));
            }
            line
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn gmail_manager(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let mut mode = args.str("mode").to_lowercase();
    if mode.is_empty() {
        mode = "summarize".into();
    }
    if matches!(mode.as_str(), "configure" | "setup" | "save_credentials")
        || ["app_password", "passkey", "gmail_app_password"].iter().any(|k| args.has(k))
    {
        return Ok(BY_VOICE.into());
    }
    let mail = match ctx.services.ext::<Gmail>() {
        Ok(mail) if mail.configured() => mail,
        _ => return Ok(NOT_SET_UP.into()),
    };
    let count = args.int("max_results", 5)?.clamp(1, 20) as usize;
    match mode.as_str() {
        "summarize" | "unread" | "check" => {
            let (total, items) = mail.unread(count)?;
            if total == 0 {
                return Ok("There is no unread email.".into());
            }
            Ok(format!(
                "There {} {}. Newest first. {}",
                if total == 1 { "is" } else { "are" },
                plural(total, "unread email"),
                lines(&items, mode == "summarize")
            ))
        }
        "search" => {
            let query = args.str("query");
            let (total, items) = mail.search(&query, count)?;
            if total == 0 {
                return Ok(format!("No email in the inbox matches '{query}'."));
            }
            Ok(format!(
                "{} in the inbox match '{query}'. Newest first. {}",
                plural(total, "email"),
                lines(&items, true)
            ))
        }
        "send" => {
            let (to, body) = (args.str("to"), args.str("body"));
            let mut subject = args.str("subject");
            if subject.is_empty() {
                subject = "Message from Alfred".into();
            }
            if [&to, &subject].iter().any(|v| v.contains(['\r', '\n'])) {
                bail!("The address and the subject must be a single line each. Nothing was sent.");
            }
            if !to.contains('@') {
                bail!("I need the recipient's email address to send that.");
            }
            if body.is_empty() {
                bail!("What should the email say?");
            }
            Ok(ctx.confirm(
                "gmail_send",
                &format!("Send email to {to}"),
                &format!("To: {to}\nSubject: {subject}\n\n{body}"),
                move || mail.send(&to, &subject, &body),
            ))
        }
        _ => bail!("Unknown mode. Use summarize, unread, search or send."),
    }
}

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "gmail_manager",
            "Reads and sends Gmail. Use for 'any new mail', 'what is in my inbox', 'find the \
             email from Anna', 'email Sam that I am late'. Sending waits for the user's Yes on \
             screen. Credentials are entered in Settings, never by voice.",
            gmail_manager,
        )
        .param("mode", string("summarize | unread | search | send | configure"))
        .param("user", string("Not used: the address is entered in Settings."))
        .param("app_password", string("Not used: the app password is entered in Settings."))
        .param("query", string("search: Gmail search text, e.g. a name, a subject word or 'from:anna'."))
        .param("max_results", integer("How many messages to read out. Default 5."))
        .param("to", string("send: the recipient's email address."))
        .param("subject", string("send: the subject line."))
        .param("body", string("send: the text of the email."))
        .required(&["mode"])
        .needs("Gmail", |_, s| s.mail.get().is_some_and(|m| m.configured()))
        .scheduling(Scheduling::WhenIdle)
        .declare_behavior(),
    );
}
