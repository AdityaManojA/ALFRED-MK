"""gmail_manager, send_message, meeting_notes: parity, the confirm gate, recording."""
from __future__ import annotations

import imaplib
import logging
import sys
import wave
from pathlib import Path

import pytest

from alfred.bus import ConfirmRequested, MicMuted, ShowContent
from alfred.config import get_config
from alfred.services.mail import AUTH_FAILED, Gmail
from alfred.tools import comms
from test_mail import PACKED, PASSWORD, FakeImap, FakeSmtp

PENDING = "[CONFIRMATION_PENDING]"


@pytest.fixture(autouse=True)
def _clean(monkeypatch):
    monkeypatch.setattr(comms, "_STEP_S", 0.0)
    monkeypatch.setattr(comms, "_LAUNCH_S", 0.01)
    yield
    comms._finish()


@pytest.mark.parametrize("name", ["gmail_manager", "send_message", "meeting_notes"])
def test_schema_parity(assert_matches_legacy, name) -> None:
    assert_matches_legacy(name)


# ---- gmail ------------------------------------------------------------------
@pytest.fixture
def smtp(services) -> FakeSmtp:
    get_config().update({"gmail_user": "me@example.com", "gmail_app_password": PASSWORD})
    smtp = FakeSmtp()
    services.mail = Gmail(imap_factory=lambda: FakeImap(unseen=7), smtp_factory=lambda: smtp)
    return smtp


def test_gmail_reads(call_tool, smtp) -> None:
    text = call_tool("gmail_manager", mode="unread", max_results=2)
    assert text.startswith("There are 7 unread emails.")
    assert "Sender 7: Subject 7. Sender 6: Subject 6." in text and "Sender 5" not in text
    assert "Body 7" in call_tool("gmail_manager", mode="summarize", max_results=1)
    assert call_tool("gmail_manager", mode="search", query="from:anna").startswith(
        "7 emails in the inbox match 'from:anna'.")
    assert call_tool("gmail_manager", mode="search") == "What should I search the mail for?"


def test_gmail_not_set_up_and_auth_failure(call_tool, services) -> None:
    assert "not set up" in call_tool("gmail_manager", mode="unread")
    services.mail = Gmail()
    assert "not set up" in call_tool("gmail_manager", mode="unread")
    get_config().update({"gmail_user": "me@example.com", "gmail_app_password": PASSWORD})
    services.mail = Gmail(imap_factory=lambda: FakeImap(login_error=imaplib.IMAP4.error("no")))
    assert call_tool("gmail_manager", mode="unread") == AUTH_FAILED


def test_gmail_configure_points_to_settings_and_stores_nothing(call_tool, caplog) -> None:
    caplog.set_level(logging.DEBUG)
    for args in ({"mode": "configure", "user": "me@example.com", "app_password": PASSWORD},
                 {"mode": "unread", "app_password": PASSWORD}):
        text = call_tool("gmail_manager", **args)
        assert "Settings" in text and PASSWORD not in text
    assert get_config().get("gmail_app_password") is None
    assert not any(PASSWORD in r.getMessage() for r in caplog.records)


def test_gmail_send_waits_for_yes(call_tool, smtp, confirm, fake_bus, fake_session,
                                  caplog) -> None:
    caplog.set_level(logging.DEBUG)
    text = call_tool("gmail_manager", mode="send", to="sam@example.com", subject="Late",
                     body="Ten minutes.")
    assert text.startswith(PENDING) and not smtp.sent
    asked = fake_bus.last(ConfirmRequested)
    assert "sam@example.com" in asked.title
    assert "sam@example.com" in asked.detail and "Late" in asked.detail
    confirm.resolve("gmail_send", True)
    assert len(smtp.sent) == 1 and smtp.sent[0]["Subject"] == "Late"
    assert fake_session.said[-1][0] == "Email sent to sam@example.com."
    confirm.resolve("gmail_send", True)         # a stale Yes sends nothing more
    assert len(smtp.sent) == 1
    for r in caplog.records:
        assert PACKED not in r.getMessage() and PASSWORD not in r.getMessage()


def test_gmail_send_no_sends_nothing(call_tool, smtp, confirm) -> None:
    call_tool("gmail_manager", mode="send", to="sam@example.com", body="Hi")
    confirm.resolve("gmail_send", False)
    assert not smtp.sent
    assert "email address" in call_tool("gmail_manager", mode="send", to="Sam", body="Hi")
    assert "say" in call_tool("gmail_manager", mode="send", to="sam@example.com")
    assert not smtp.sent


# ---- send_message -----------------------------------------------------------
def test_message_waits_for_yes_and_leaves_the_clipboard_alone(
        call_tool, confirm, fake_bus, fake_platform, fake_session, monkeypatch) -> None:
    monkeypatch.setitem(sys.modules, "pyperclip", None)     # importing it would raise
    fake_platform.answers["frontmost"] = ("WhatsApp", "Chats")
    text = call_tool("send_message", receiver="Mum", message_text="On my way", platform="wp")
    assert text.startswith(PENDING) and fake_platform.calls == []
    asked = fake_bus.last(ConfirmRequested)
    assert all(part in asked.title + asked.detail for part in ("WhatsApp", "Mum", "On my way"))
    confirm.resolve("send_message", True)
    acts = [c for c in fake_platform.calls if c[0] not in ("frontmost", "on_frontmost_changed")]
    # every text goes through platform.paste_text, which restores the clipboard itself
    assert acts == [("open_app", ("WhatsApp",)), ("hotkey", ("mod", "f")),
                    ("paste_text", ("Mum",)), ("press", ("enter",)),
                    ("paste_text", ("On my way",)), ("press", ("enter",))]
    assert fake_session.said[-1][0].startswith("Message sent to Mum on WhatsApp.")


def test_message_no_sends_nothing(call_tool, confirm, fake_platform) -> None:
    call_tool("send_message", receiver="Mum", message_text="Hi", platform="Telegram")
    confirm.resolve("send_message", False)
    assert fake_platform.calls == []


def test_message_is_not_typed_into_another_app(call_tool, confirm, fake_platform,
                                               fake_session) -> None:
    call_tool("send_message", receiver="Mum", message_text="Hi", platform="discord")
    confirm.resolve("send_message", True)       # frontmost stays Finder
    assert not fake_platform.called("paste_text") and not fake_platform.called("press")
    assert "nothing was sent" in fake_session.said[-1][0]


def test_platform_names(call_tool, confirm) -> None:
    assert [comms._app_for(p) for p in ("signal", "tg", "the Discord app", "ig", "fb", "sms")] \
        == ["Signal", "Telegram", "Discord", "Instagram", "Messenger", ""]
    for name in ("Instagram", "facebook", "Slack"):
        text = call_tool("send_message", receiver="Mum", message_text="Hi", platform=name)
        assert "WhatsApp, Telegram, Signal or Discord" in text
    assert confirm.pending_title() is None


# ---- meeting_notes ----------------------------------------------------------
class FakeAudioIn:
    def __init__(self) -> None:
        self.taps: list = []

    def is_open(self) -> bool:
        return True

    def add_tap(self, fn):
        self.taps.append(fn)
        return lambda: self.taps.remove(fn)

    def feed(self, samples: int) -> None:
        for tap in list(self.taps):
            tap(b"\x01\x00" * samples)


class FakeWake:
    def status(self) -> str:
        return "ready"


@pytest.fixture
def audio(services) -> FakeAudioIn:
    services.audio_in, services.wake = FakeAudioIn(), FakeWake()
    return services.audio_in


def test_meeting_records_and_writes_notes(call_tool, audio, fake_bus, fake_llm,
                                          monkeypatch) -> None:
    monkeypatch.setattr(comms, "_PIECE_S", 1)
    text = call_tool("meeting_notes", action="start", title="Budget: Q3/plan")
    assert text.startswith("Recording.") and call_tool.result.then == "sleep"
    assert len(audio.taps) == 1 and comms.is_recording()
    assert "already" in call_tool("meeting_notes", action="start")
    assert call_tool("meeting_notes", action="status") == "Recording 'Budget: Q3/plan'."
    audio.feed(16000)
    fake_bus.publish(MicMuted(True))
    audio.feed(16000)                           # muted: must not reach the file
    fake_bus.publish(MicMuted(False))
    audio.feed(8000)
    fake_llm.replies = ["Speaker 1: we cut travel.", "NOTHING", "Short summary.\n\n## To do"]
    text = call_tool("meeting_notes", action="stop")
    assert text == ("The notes for 'Budget: Q3/plan' are on screen and saved in Documents, "
                    "Alfred Meetings.")
    assert audio.taps == [] and not comms.is_recording()
    folder = Path.home() / "Documents" / "Alfred Meetings"
    (wav,), (notes,) = list(folder.glob("*.wav")), list(folder.glob("*.md"))
    assert wav.stem == notes.stem and wav.stem.endswith("Budget Q3plan")
    with wave.open(str(wav)) as w:
        assert (w.getframerate(), w.getnchannels(), w.getnframes()) == (16000, 1, 24000)
    body = notes.read_text(encoding="utf-8")
    assert body.startswith("# Budget: Q3/plan\n\nShort summary.")
    assert body.endswith("## Transcript\n\nSpeaker 1: we cut travel.\n")
    assert len(fake_llm.prompts) == 3           # two one-second pieces, then the summary
    shown = fake_bus.last(ShowContent)
    assert "Short summary." in shown.text and "Speaker 1" not in shown.text
    assert call_tool("meeting_notes", action="stop") == "I am not recording."


def test_meeting_keeps_the_recording_when_the_write_up_fails(call_tool, audio, fake_bus) -> None:
    call_tool("meeting_notes", action="start")
    audio.feed(1600)
    text = call_tool("meeting_notes", action="stop")    # FakeLLM answers "" = failure
    assert "could not be transcribed" in text and "recording is safe" in text
    folder = Path.home() / "Documents" / "Alfred Meetings"
    assert len(list(folder.glob("*.wav"))) == 1 and not list(folder.glob("*.md"))
    assert audio.taps == [] and not fake_bus.of(ShowContent)


def test_meeting_start_refusals_and_wake_word_off(call_tool, services, fake_session) -> None:
    assert "not running" in call_tool("meeting_notes", action="start")
    services.audio_in = FakeAudioIn()
    fake_session.state = lambda: "muted"
    assert "muted" in call_tool("meeting_notes", action="start")
    assert not comms.is_recording()
    del fake_session.state
    text = call_tool("meeting_notes", action="start")   # no wake listener: must stay awake
    assert text.startswith("Recording.") and call_tool.result.then == ""
    assert call_tool("meeting_notes", action="status") == "Recording 'Meeting'."
    assert "Unknown action" in call_tool("meeting_notes", action="pause")
