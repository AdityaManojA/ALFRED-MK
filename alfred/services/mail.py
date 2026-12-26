"""Gmail over IMAP and SMTP with a Google app password (the `Mail` Protocol)."""
from __future__ import annotations

from typing import Any, Callable

from alfred import AlfredError
from alfred import log as log_mod
from alfred.config import Config, get_config

log = log_mod.get(__name__)

# First name is the one Settings writes; the rest are legacy spellings, read only.
USER_KEYS = ("gmail_user", "gmail_email", "email", "user_email")
PASSWORD_KEYS = ("gmail_app_password", "gmail_passkey", "gmail_password", "app_password",
                 "passkey")
NOT_SET_UP = "Gmail is not set up. Add the address and an app password in Settings."
AUTH_FAILED = "Gmail refused the sign-in. Check the address and app password in Settings."
OFFLINE = "I could not reach Gmail. Check the internet connection."
_PEEK = "(BODY.PEEK[]<0.20000>)"    # only each message's start: whole messages took 6-30 s
_TIMEOUT_S = 15.0


def _header(value: Any) -> str:
    """An RFC 2047 header as plain text."""
    from email.header import decode_header
    try:
        return "".join(
            text.decode(enc or "utf-8", "replace") if isinstance(text, bytes) else text
            for text, enc in decode_header(str(value or ""))).strip()
    except (LookupError, ValueError):       # unknown charset, broken encoding
        return str(value or "").strip()


def _snippet(msg: Any, limit: int = 240) -> str:
    """The start of the first text/plain part, whitespace collapsed."""
    for part in msg.walk():
        if part.get_content_type() != "text/plain" or \
                "attachment" in str(part.get("Content-Disposition", "")):
            continue
        try:
            raw = part.get_payload(decode=True) or b""
            text = raw.decode(part.get_content_charset() or "utf-8", "replace")
        except (LookupError, ValueError, TypeError):
            continue
        text = " ".join(text.split())
        return text[:limit] + ("..." if len(text) > limit else "")
    return ""


class Gmail:
    """One short connection per call. Errors are AlfredError sentences that never carry
    the server's text or the password."""

    def __init__(self, config: Config | None = None, *,
                 imap_factory: Callable[[], Any] | None = None,
                 smtp_factory: Callable[[], Any] | None = None) -> None:
        self._config = config
        self._imap_factory = imap_factory
        self._smtp_factory = smtp_factory

    def _creds(self) -> tuple[str, str]:
        cfg = self._config or get_config()
        user = next((str(v).strip() for k in USER_KEYS if (v := cfg.get(k))), "")
        password = next((str(v) for k in PASSWORD_KEYS if (v := cfg.get(k))), "")
        return user, "".join(password.split())     # Google shows the password in groups of four

    def configured(self) -> bool:
        return all(self._creds())

    def _inbox(self) -> Any:
        """A logged-in IMAP connection with INBOX selected read-only."""
        import imaplib
        user, password = self._creds()
        if not (user and password):
            raise AlfredError(NOT_SET_UP)
        try:
            imap = self._imap_factory() if self._imap_factory else imaplib.IMAP4_SSL(
                "imap.gmail.com", 993, timeout=_TIMEOUT_S)
        except OSError:
            raise AlfredError(OFFLINE) from None
        try:
            imap.login(user, password)
            imap.select("INBOX", readonly=True)
        except imaplib.IMAP4.error:
            self._close(imap)
            log.warning("gmail sign-in refused")
            raise AlfredError(AUTH_FAILED) from None    # `from None`: the cause may quote the login
        except OSError:
            self._close(imap)
            raise AlfredError(OFFLINE) from None
        return imap

    @staticmethod
    def _close(imap: Any) -> None:
        for step in ("close", "logout"):
            try:
                getattr(imap, step)()
            except Exception:       # already gone; nothing to tell the user
                pass

    def _read(self, max_count: int, query: str = "") -> tuple[int, list[dict]]:
        import email
        import imaplib
        imap = self._inbox()
        try:
            if query:
                # Gmail's own search syntax ('from:anna'), sent as a literal so quotes
                # and non-ASCII text need no escaping.
                imap.literal = query.encode("utf-8")
                status, found = imap.search("UTF-8", "X-GM-RAW")
            else:
                status, found = imap.search(None, "UNSEEN")
            if status != "OK":
                raise AlfredError("Gmail could not run that search.")
            ids = (found[0] or b"").split() if found else []
            if not ids or max_count <= 0:
                return len(ids), []
            status, data = imap.fetch(b",".join(ids[-max_count:]), _PEEK)
            if status != "OK":
                raise AlfredError("Gmail did not return the messages.")
        except imaplib.IMAP4.error:
            raise AlfredError("Gmail did not accept that request.") from None
        except OSError:
            raise AlfredError(OFFLINE) from None
        finally:
            self._close(imap)
        parts = [d for d in data or [] if isinstance(d, tuple) and len(d) > 1]
        parts.sort(key=lambda d: int(d[0].split()[0]) if d[0].split()[0].isdigit() else 0,
                   reverse=True)                        # newest first
        items = []
        for _, raw in parts:
            msg = email.message_from_bytes(raw)
            sender = _header(msg.get("From")) or "Unknown sender"
            items.append({"sender": sender.split("<")[0].strip().strip('"') or sender,
                          "subject": _header(msg.get("Subject")) or "(no subject)",
                          "snippet": _snippet(msg)})
        return len(ids), items

    def unread(self, max_count: int = 5) -> tuple[int, list[dict]]:
        """(how many are unread in the inbox, the newest max_count of them)."""
        return self._read(max_count)

    def search(self, query: str, max_count: int = 5) -> tuple[int, list[dict]]:
        """(how many inbox messages match the Gmail query, the newest max_count)."""
        if not query.strip():
            raise AlfredError("What should I search the mail for?")
        return self._read(max_count, query.strip())

    def send(self, to: str, subject: str, body: str) -> str:
        """Send a plain-text mail. Returns a sentence; raises AlfredError on failure."""
        import smtplib
        from email.message import EmailMessage
        user, password = self._creds()
        if not (user and password):
            raise AlfredError(NOT_SET_UP)
        to = to.strip()
        if "@" not in to or any(c.isspace() for c in to):
            raise AlfredError(f"'{to}' is not an email address.")
        msg = EmailMessage()
        msg["From"], msg["To"] = user, to
        msg["Subject"] = " ".join(subject.split()) or "Message from Alfred"
        msg.set_content(body.strip())
        try:
            smtp = self._smtp_factory() if self._smtp_factory else smtplib.SMTP_SSL(
                "smtp.gmail.com", 465, timeout=_TIMEOUT_S)
            with smtp:
                smtp.login(user, password)
                smtp.send_message(msg)
        except smtplib.SMTPAuthenticationError:
            log.warning("gmail sign-in refused")
            raise AlfredError(AUTH_FAILED) from None
        except smtplib.SMTPRecipientsRefused:
            raise AlfredError(f"Gmail refused the address {to}.") from None
        except smtplib.SMTPException:
            raise AlfredError("Gmail did not accept the email.") from None
        except OSError:
            raise AlfredError(OFFLINE) from None
        return f"Email sent to {to}."
