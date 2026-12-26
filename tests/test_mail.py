"""Gmail service: parsing, the true unread total, error sentences, no password leaks."""
from __future__ import annotations

import imaplib
import logging
import smtplib
from email.message import EmailMessage

import pytest

from alfred import AlfredError
from alfred.config import get_config
from alfred.services.mail import AUTH_FAILED, NOT_SET_UP, OFFLINE, Gmail

PASSWORD = "abcd efgh ijkl mnop"
PACKED = "abcdefghijklmnop"


def raw(sender: str, subject: str, body: str) -> bytes:
    m = EmailMessage()
    m["From"], m["Subject"] = sender, subject
    m.set_content(body)
    return m.as_bytes()


class FakeImap:
    def __init__(self, unseen: int = 0, login_error: Exception | None = None) -> None:
        self.unseen, self.login_error = unseen, login_error
        self.literal: bytes | None = None
        self.log: list[tuple] = []
        self.closed = False

    def login(self, user: str, password: str) -> None:
        self.log.append(("login", user, password))
        if self.login_error:
            raise self.login_error

    def select(self, box: str, readonly: bool = False) -> None:
        self.log.append(("select", box, readonly))

    def search(self, charset, *criteria):
        self.log.append(("search", charset, criteria, self.literal))
        return "OK", [b" ".join(str(i).encode() for i in range(1, self.unseen + 1))]

    def fetch(self, ids: bytes, what: str):
        self.log.append(("fetch", ids, what))
        out: list = []
        for i in ids.split(b","):       # oldest first, like the server
            n = int(i)
            out += [(b"%d (BODY[]<0> {99}" % n,
                     raw(f'"Sender {n}" <s{n}@example.com>', f"Subject {n}", f"Body  {n}\n")),
                    b")"]
        return "OK", out

    def close(self) -> None:
        self.closed = True

    def logout(self) -> None:
        self.log.append(("logout",))


class FakeSmtp:
    def __init__(self, error: Exception | None = None) -> None:
        self.error, self.sent, self.logins = error, [], []

    def __enter__(self):
        return self

    def __exit__(self, *exc) -> None:
        pass

    def login(self, user: str, password: str) -> None:
        self.logins.append((user, password))
        if self.error:
            raise self.error

    def send_message(self, msg) -> None:
        self.sent.append(msg)


@pytest.fixture
def creds() -> None:
    get_config().update({"gmail_user": "me@example.com", "gmail_app_password": PASSWORD})


def test_unread_parses_and_reports_the_true_total(creds) -> None:
    imap = FakeImap(unseen=12)
    total, items = Gmail(imap_factory=lambda: imap).unread(3)
    assert total == 12
    assert items == [{"sender": f"Sender {n}", "subject": f"Subject {n}",
                      "snippet": f"Body {n}"} for n in (12, 11, 10)]
    assert ("login", "me@example.com", PACKED) in imap.log      # spaces stripped
    assert ("select", "INBOX", True) in imap.log
    assert ("fetch", b"10,11,12", "(BODY.PEEK[]<0.20000>)") in imap.log
    assert imap.closed


def test_empty_inbox(creds) -> None:
    assert Gmail(imap_factory=FakeImap).unread() == (0, [])


def test_search_uses_gmail_syntax_as_a_literal(creds) -> None:
    imap = FakeImap(unseen=2)
    total, items = Gmail(imap_factory=lambda: imap).search('from:"anné"', 1)
    assert (total, len(items)) == (2, 1)
    assert ("search", "UTF-8", ("X-GM-RAW",), 'from:"anné"'.encode()) in imap.log


def test_not_configured() -> None:
    mail = Gmail(imap_factory=FakeImap)
    assert not mail.configured()
    for call in (mail.unread, lambda: mail.send("a@b.c", "s", "b")):
        with pytest.raises(AlfredError, match="not set up"):
            call()
    assert NOT_SET_UP


def test_legacy_key_names_are_read() -> None:
    get_config().update({"gmail_email": "old@example.com", "gmail_passkey": PASSWORD})
    assert Gmail().configured()


def test_auth_failure_and_offline_are_sentences_without_the_password(creds, caplog) -> None:
    caplog.set_level(logging.DEBUG)
    refused = FakeImap(login_error=imaplib.IMAP4.error(f"bad login {PACKED}"))
    with pytest.raises(AlfredError) as e:
        Gmail(imap_factory=lambda: refused).unread()
    assert str(e.value) == AUTH_FAILED and e.value.__cause__ is None and refused.closed

    def down():
        raise OSError("no route")
    with pytest.raises(AlfredError, match=OFFLINE):
        Gmail(imap_factory=down).unread()
    smtp = FakeSmtp(smtplib.SMTPAuthenticationError(535, PACKED.encode()))
    with pytest.raises(AlfredError) as e:
        Gmail(smtp_factory=lambda: smtp).send("a@b.co", "s", "b")
    assert str(e.value) == AUTH_FAILED
    with pytest.raises(AlfredError, match=OFFLINE):
        Gmail(smtp_factory=down).send("a@b.co", "s", "b")
    for record in caplog.records:
        assert PACKED not in record.getMessage() and PASSWORD not in record.getMessage()
        assert not record.exc_info


def test_send(creds) -> None:
    smtp = FakeSmtp()
    mail = Gmail(smtp_factory=lambda: smtp)
    assert mail.send(" a@b.co ", "Hello\nBcc: x@y.z", "Body text") == "Email sent to a@b.co."
    (msg,) = smtp.sent
    assert (msg["To"], msg["From"]) == ("a@b.co", "me@example.com")
    assert msg["Subject"] == "Hello Bcc: x@y.z" and msg["Bcc"] is None     # no header injection
    assert msg.get_content().strip() == "Body text"
    assert smtp.logins == [("me@example.com", PACKED)]
    with pytest.raises(AlfredError, match="not an email address"):
        mail.send("nobody", "s", "b")
    assert len(smtp.sent) == 1
