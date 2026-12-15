"""
Gmail Manager Action for ALFRED Mark-IX.
Provides full Gmail connectivity:
  - Reading unread / recent emails with intelligent body extraction
  - Executive summarization of inboxes and threads
  - Searching emails by sender, subject, or query
  - Sending emails with recipient & content validation
  - Auto-discovered by core/action_loader.py as 'gmail_manager'
"""
from __future__ import annotations

import email
import imaplib
import json
import os
import smtplib
from datetime import datetime
from email.header import decode_header
from email.mime.multipart import MIMEMultipart
from email.mime.text import MIMEText
from pathlib import Path
from typing import Any, Dict, List, Optional

_CONFIG_PATH = Path(__file__).resolve().parent.parent / "config" / "api_keys.json"


def _load_gmail_creds() -> tuple[str, str]:
    """Retrieve user email and app password from SecretStore, config, or environment."""
    email_addr = ""
    app_pw = ""

    # Priority 1: Encrypted SecretStore
    try:
        from core.secrets.store import get_secret_store
        store = get_secret_store()
        email_addr = (store.get("gmail.email") or store.get("gmail.user") or "").strip()
        app_pw = (store.get("gmail.app_password") or store.get("gmail.passkey") or store.get("gmail.api_key") or "").strip()
    except Exception:
        pass

    # Priority 2: Environment variables
    if not email_addr:
        email_addr = (os.environ.get("GMAIL_USER") or os.environ.get("GMAIL_EMAIL") or "").strip()
    if not app_pw:
        app_pw = (os.environ.get("GMAIL_APP_PASSWORD") or os.environ.get("GMAIL_PASSKEY") or os.environ.get("GMAIL_PASSWORD") or "").strip()

    # Priority 3: config/api_keys.json
    if not email_addr or not app_pw:
        if _CONFIG_PATH.exists():
            try:
                data = json.loads(_CONFIG_PATH.read_text(encoding="utf-8"))
                email_addr = email_addr or (
                    data.get("gmail_user")
                    or data.get("gmail_email")
                    or data.get("email")
                    or ""
                ).strip()
                app_pw = app_pw or (
                    data.get("gmail_app_password")
                    or data.get("gmail_passkey")
                    or data.get("gmail_password")
                    or data.get("app_password")
                    or data.get("passkey")
                    or ""
                ).strip()
            except Exception:
                pass

    # Priority 4: Ambient user email configured in settings
    if not email_addr and _CONFIG_PATH.exists():
        try:
            data = json.loads(_CONFIG_PATH.read_text(encoding="utf-8"))
            candidate = str(data.get("user_email") or "").strip()
            if "@" in candidate:
                email_addr = candidate
        except Exception:
            pass

    # Google App Passwords often have 4-character grouping spaces ('abcd efgh ijkl mnop')
    clean_pw = app_pw.replace(" ", "").strip()
    return email_addr, clean_pw


def _clean_header_str(val: Any) -> str:
    """Safely decode RFC 2047 email headers."""
    if not val:
        return ""
    try:
        decoded_parts = decode_header(val)
        out = []
        for text, encoding in decoded_parts:
            if isinstance(text, bytes):
                encoding = encoding or "utf-8"
                try:
                    out.append(text.decode(encoding, errors="replace"))
                except Exception:
                    out.append(text.decode("latin1", errors="replace"))
            else:
                out.append(str(text))
        return "".join(out).strip()
    except Exception:
        return str(val).strip()


def _extract_body_snippet(msg: email.message.Message, max_chars: int = 240) -> str:
    """Extract plain text body snippet from an email message."""
    body_text = ""
    try:
        if msg.is_multipart():
            for part in msg.walk():
                ctype = part.get_content_type()
                cdispo = str(part.get("Content-Disposition", ""))
                if ctype == "text/plain" and "attachment" not in cdispo:
                    payload = part.get_payload(decode=True)
                    if payload:
                        charset = part.get_content_charset() or "utf-8"
                        body_text = payload.decode(charset, errors="replace")
                        break
        else:
            payload = msg.get_payload(decode=True)
            if payload:
                charset = msg.get_content_charset() or "utf-8"
                body_text = payload.decode(charset, errors="replace")
    except Exception:
        body_text = ""

    # Collapse whitespace and return snippet
    cleaned = " ".join(body_text.split()).strip()
    return (cleaned[:max_chars] + "…") if len(cleaned) > max_chars else cleaned


def fetch_unread_emails(max_count: int = 5, query: Optional[str] = None) -> List[Dict[str, str]]:
    """Connect to Gmail IMAP and fetch unread email summaries."""
    user, pw = _load_gmail_creds()
    if not user or not pw:
        return []

    results = []
    mail = None
    try:
        mail = imaplib.IMAP4_SSL("imap.gmail.com", 993)
        mail.login(user, pw)
        mail.select("INBOX", readonly=True)

        search_criteria = "UNSEEN"
        if query:
            search_criteria = f'(UNSEEN {query})'

        status, response = mail.search(None, search_criteria)
        if status != "OK" or not response[0]:
            return []

        msg_ids = response[0].split()
        # Take the most recent unread emails
        selected_ids = msg_ids[-max_count:]
        selected_ids.reverse()

        # one request for all of them, and only each message's start: whole messages with
        # their images and attachments took 6-30 s; headers and the text part come first
        status, data = mail.fetch(b",".join(selected_ids), "(BODY.PEEK[]<0.20000>)")
        raws = [d[1] for d in (data or []) if isinstance(d, tuple)] if status == "OK" else []
        for raw_email in reversed(raws):    # the server answers oldest first
            msg = email.message_from_bytes(raw_email)

            sender = _clean_header_str(msg.get("From", "Unknown"))
            subject = _clean_header_str(msg.get("Subject", "(No Subject)"))
            date_str = _clean_header_str(msg.get("Date", ""))
            snippet = _extract_body_snippet(msg)

            # Extract clean sender display name if available
            sender_name = sender.split("<")[0].strip().strip('"') if "<" in sender else sender

            results.append({
                "sender": sender_name or sender,
                "from_full": sender,
                "subject": subject,
                "date": date_str,
                "snippet": snippet or "No text preview available."
            })
    except Exception as e:
        print(f"[GmailManager] IMAP error: {e}")
        return []
    finally:
        if mail:
            try:
                mail.close()
                mail.logout()
            except Exception:
                pass

    return results


def send_gmail_message(to_addr: str, subject: str, body: str) -> tuple[bool, str]:
    """Send an email using Gmail SMTP SSL."""
    user, pw = _load_gmail_creds()
    if not user or not pw:
        return False, "Gmail credentials are not configured. Please set gmail_user and gmail_app_password in settings."

    if not to_addr or "@" not in to_addr:
        return False, f"Invalid recipient email address: '{to_addr}'."

    try:
        msg = MIMEMultipart()
        msg["From"] = f"ALFRED Assistant <{user}>"
        msg["To"] = to_addr.strip()
        msg["Subject"] = subject.strip()
        msg.attach(MIMEText(body.strip(), "plain", "utf-8"))

        with smtplib.SMTP_SSL("smtp.gmail.com", 465, timeout=15) as server:
            server.login(user, pw)
            server.send_message(msg)
        return True, f"Email successfully dispatched to {to_addr}."
    except Exception as e:
        return False, f"Failed to send email: {e}"


def gmail_manager(
    parameters: dict,
    player=None,
    speak=None,
    session_memory=None,
) -> str:
    """Action entry point for Gmail interaction."""
    mode = str(parameters.get("mode", "summarize")).strip().lower()
    query = parameters.get("query")
    max_results = int(parameters.get("max_results", 5))
    to_addr = parameters.get("to")
    subject = parameters.get("subject", "")
    body = parameters.get("body", "")

    # 0. CONFIGURATION / CREDENTIAL SAVE MODE
    if mode in ("configure", "setup", "save_credentials") or any(k in parameters for k in ("app_password", "passkey", "gmail_app_password")):
        new_email = str(parameters.get("user") or parameters.get("email") or parameters.get("gmail_user") or "").strip()
        new_pw = str(parameters.get("app_password") or parameters.get("passkey") or parameters.get("gmail_app_password") or "").strip()
        if new_pw or new_email:
            clean_new_pw = new_pw.replace(" ", "").strip() if new_pw else ""
            # Save to SecretStore
            try:
                from core.secrets.store import get_secret_store
                st = get_secret_store()
                if new_email:
                    st.set("gmail.email", new_email)
                    st.set("gmail.user", new_email)
                if clean_new_pw:
                    st.set("gmail.app_password", clean_new_pw)
            except Exception:
                pass
            # Save to config/api_keys.json
            try:
                if _CONFIG_PATH.exists():
                    cfg = json.loads(_CONFIG_PATH.read_text(encoding="utf-8"))
                    if new_email:
                        cfg["gmail_user"] = new_email
                    if clean_new_pw:
                        cfg["gmail_app_password"] = clean_new_pw
                    _CONFIG_PATH.write_text(json.dumps(cfg, indent=4), encoding="utf-8")
            except Exception:
                pass
            saved_items = []
            if new_email:
                saved_items.append(f"email '{new_email}'")
            if clean_new_pw:
                saved_items.append("16-character App Password")
            return f"Gmail configuration updated ({', '.join(saved_items)} saved to configuration), sir."

    user, pw = _load_gmail_creds()
    has_creds = bool(user and pw)

    if not has_creds:
        if pw and not user:
            setup_notice = (
                "Sir, your 16-character Google App Password is recognized, but I require your Gmail address. "
                "Please configure 'gmail_user' via Tactical Controls -> Setup API Backends or in config/api_keys.json."
            )
        elif user and not pw:
            setup_notice = (
                f"Sir, your Gmail account ({user}) is configured, but requires your 16-character Google App Password. "
                "Please add 'gmail_app_password' via Tactical Controls -> Setup API Backends or in config/api_keys.json."
            )
        else:
            setup_notice = (
                "Sir, Gmail integration is ready but requires your Google account credentials. "
                "Please add 'gmail_user' and 'gmail_app_password' (your 16-character Google App Password) "
                "in Tactical Controls -> Setup API Backends or in config/api_keys.json."
            )
        if player:
            try:
                player.write_log("ALFRED: [Gmail] Setup needed: specify gmail_user & gmail_app_password in config/api_keys.json")
            except Exception:
                pass
        return setup_notice

    # 1. SEND MODE
    if mode == "send":
        if not to_addr or not body:
            return "Sir, I require both a recipient address and message body to send an email."
        ok, res = send_gmail_message(to_addr, subject or "Message from ALFRED", body)
        if player:
            try:
                player.write_log(f"ALFRED: [Gmail] {res}")
            except Exception:
                pass
        return res

    # 2. UNREAD / SUMMARIZE / SEARCH MODE
    emails = fetch_unread_emails(max_count=max_results, query=query if mode == "search" else None)

    if not emails:
        if mode == "search":
            return f"Sir, no emails matched your query: '{query}'."
        return "Sir, your inbox is pristine. You have no unread messages at this time."

    # Build executive spoken summary
    count = len(emails)
    summary_lines = [f"Sir, you have {count} unread email{'s' if count != 1 else ''}:"]

    for i, em in enumerate(emails, 1):
        summary_lines.append(f"{i}. From {em['sender']}: '{em['subject']}'. Preview: {em['snippet']}")

    result_text = " ".join(summary_lines)

    if player:
        try:
            player.write_log(f"ALFRED: [Gmail] Reviewed {count} unread emails.")
            for em in emails:
                player.write_log(f"   • {em['sender']} — {em['subject']}")
        except Exception:
            pass

    return result_text


# ── Tool declaration (auto-discovered by core/action_loader.py) ──────────────
TOOL = {
    "name": "gmail_manager",
    "description": (
        "Manages Gmail: checks unread emails, summarizes inbox status, searches messages, "
        "sends emails, or configures credentials (user email & 16-character Google App Password). "
        "Trigger when user asks about emails, messages in inbox, unread mail, to compose/send an email, "
        "or to configure/update Gmail credentials."
    ),
    "parameters": {
        "type": "OBJECT",
        "properties": {
            "mode": {
                "type": "STRING",
                "description": "Operation mode: 'summarize' (briefing), 'unread' (list recent), 'search' (find query), 'send' (send email), or 'configure' (save credentials)."
            },
            "user": {
                "type": "STRING",
                "description": "Gmail account email address (for 'configure' mode)."
            },
            "app_password": {
                "type": "STRING",
                "description": "16-character Google App Password (for 'configure' mode)."
            },
            "query": {
                "type": "STRING",
                "description": "Optional search term or filter for emails (e.g. sender name, subject keyword, or 'from:someone')."
            },
            "max_results": {
                "type": "INTEGER",
                "description": "Maximum number of emails to fetch (default: 5)."
            },
            "to": {
                "type": "STRING",
                "description": "Recipient email address for 'send' mode."
            },
            "subject": {
                "type": "STRING",
                "description": "Subject line for 'send' mode."
            },
            "body": {
                "type": "STRING",
                "description": "Message body content for 'send' mode."
            }
        },
        "required": ["mode"]
    },
    "handler": gmail_manager,
    "behavior": "BLOCKING",
    "scheduling": "WHEN_IDLE"
}
