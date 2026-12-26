//! Sending mail.
use std::time::Duration;

use lettre::message::header::ContentType;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Address, Message, SmtpTransport, Transport};

use crate::gmail::{Fail, Login, Outgoing};

pub fn is_address(to: &str) -> bool {
    !to.chars().any(|c| c.is_whitespace() || c.is_control()) && to.parse::<Address>().is_ok()
}

pub fn message(from: &str, mail: &Outgoing) -> Result<Message, Fail> {
    Message::builder()
        .from(from.parse().map_err(|_| Fail::Auth)?)
        .to(mail.to.parse().map_err(|_| Fail::Recipient)?)
        .subject(mail.subject)
        .header(ContentType::TEXT_PLAIN)
        .body(mail.body.to_owned())
        .map_err(|_| Fail::Rejected)
}

pub fn send(login: &Login, mail: &Outgoing) -> Result<(), Fail> {
    let message = message(&login.user, mail)?;
    alfred_core::net::init_tls();
    let transport = SmtpTransport::relay("smtp.gmail.com") // implicit TLS, port 465
        .map_err(|_| Fail::Offline)?
        .credentials(Credentials::new(login.user.clone(), login.password.clone()))
        .timeout(Some(Duration::from_secs(15)))
        .build();
    transport.send(&message).map(drop).map_err(|e| match e.status().map(|c| c.to_string()) {
        Some(code) => by_code(&code),
        None if e.is_response() || e.is_client() => Fail::Rejected,
        None => Fail::Offline,
    })
}

fn by_code(code: &str) -> Fail {
    match code {
        "530" | "534" | "535" => Fail::Auth,
        "550" | "551" | "553" => Fail::Recipient,
        _ => Fail::Rejected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_headers_cannot_be_injected() {
        let mail = Outgoing { to: "a@b.co", subject: "Hi\r\nBcc: x@y.z", body: "Body text" };
        let raw = String::from_utf8(message("me@example.com", &mail).unwrap().formatted()).unwrap();
        assert!(raw.contains("To: a@b.co") && raw.contains("From: me@example.com"));
        assert!(!raw.contains("\nBcc:"), "{raw}");
        for bad in ["nobody", "a@b.co,c@d.co", "a@b.co\r\nBcc: x@y.z", "a b@c.co", ""] {
            assert!(!is_address(bad), "{bad}");
        }
        assert!(is_address("sam@example.com"));
    }

    #[test]
    fn reply_codes() {
        assert_eq!(
            [by_code("535"), by_code("553"), by_code("451")],
            [Fail::Auth, Fail::Recipient, Fail::Rejected]
        );
    }
}
