"""The in-process event bus, the audio level meter and every event type."""
from __future__ import annotations

import threading
from dataclasses import dataclass
from typing import Any, Callable

from alfred import log

Post = Callable[[Callable[[], None]], Any]   # schedules a thunk on the subscriber's thread


class Bus:
    """In-process publish/subscribe. publish() is safe from any thread and never
    raises. A handler exception is logged with the event type and swallowed
    (re-raised when ALFRED_STRICT=1)."""
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._subs: dict[type, list[tuple[Callable[[Any], None], Post | None]]] = {}

    def subscribe(self, etype: type, handler: Callable[[Any], None], *,
                  post: Post | None = None) -> Callable[[], None]:
        """Returns an unsubscribe function. post=None: the handler runs on the
        publisher's thread, inline. UI code passes alfred.ui.app.qt_post; loop code
        passes loop.call_soon_threadsafe."""
        entry = (handler, post)
        with self._lock:
            self._subs.setdefault(etype, []).append(entry)

        def unsubscribe() -> None:
            with self._lock:
                if entry in self._subs.get(etype, []):
                    self._subs[etype].remove(entry)
        return unsubscribe

    def publish(self, event: Any) -> None:
        with self._lock:
            subs = list(self._subs.get(type(event), ()))
        for handler, post in subs:
            if post is None:
                self._call(handler, event)
            else:      # a failing post (closed loop, dead window) is treated like a handler
                self._call(lambda e, h=handler, p=post: p(lambda: self._call(h, e)), event)

    def _call(self, handler: Callable[[Any], Any], event: Any) -> None:
        try:
            handler(event)
        except Exception:
            if log.strict():
                raise
            log.get(__name__).exception("handler failed for %s", type(event).__name__)

    def has_subscribers(self, etype: type) -> bool:
        with self._lock:
            return bool(self._subs.get(etype))


class Meter:
    """Audio levels 0..1. Written by audio threads, read by the orb. No locking."""
    mic: float = 0.0
    out: float = 0.0


STATES = ("offline", "initialising", "idle", "listening", "thinking",
          "speaking", "sleeping", "muted")


def _ev(cls):            # every event: frozen, slotted dataclass
    return dataclass(frozen=True, slots=True)(cls)


# ---- backend -> UI ---------------------------------------------------------

@_ev
class StateChanged:  # one of STATES
    state: str

@_ev
class LinkStatus:
    status: str
    detail: str = ""
    retry_in_s: float = 0.0
    # status: "connecting" | "online" | "offline"

@_ev
class Transcript:
    role: str
    text: str
    final: bool = False
    # role: "user" | "alfred" | "system". Non-final replaces the
    # previous non-final line of the same role.

@_ev
class Toast:  # "info" | "warn" | "error"
    text: str
    level: str = "info"

@_ev
class ShowContent:  # scrollable text panel
    title: str
    text: str

@_ev
class ShowImage:
    path: str
    caption: str = ""
    index: int = 0
    total: int = 1

@_ev
class CloseImage:
    pass

@_ev
class ConfirmRequested:
    key: str
    title: str
    detail: str
    timeout_s: float

@_ev
class ConfirmClosed:  # "yes" | "no" | "expired"
    key: str
    outcome: str

@_ev
class NeedsSetup:  # "missing_key" | "invalid_key"
    reason: str

@_ev
class AudioStatus:
    input_name: str
    output_name: str
    ok: bool
    detail: str = ""

@_ev
class MicMuted:
    muted: bool

@_ev
class WakeStatus:  # "ready" | "loading" | "off" | "unavailable"
    status: str

@_ev
class RemindersChanged:
    count: int
    next_text: str = ""

@_ev
class FocusChanged:
    active: bool
    label: str = ""
    ends_at: float = 0.0
    paused: bool = False

@_ev
class WatchChanged:
    count: int
    summary: str = ""

@_ev
class VideoRequested:
    url: str
    title: str = ""
    start_s: float = 0.0
    headers: tuple = ()

@_ev
class VideoCommand:
    action: str
    value: float = 0.0
    # "pause"|"resume"|"stop"|"seek"|"seek_rel"|"volume"|"fullscreen"

@_ev
class VideoState:
    state: str
    title: str = ""
    position_s: float = 0.0
    duration_s: float = 0.0
    # "loading" | "playing" | "paused" | "stopped" | "error"

@_ev
class MusicCommand:
    action: str
    value: float = 0.0
    # "play"|"pause"|"toggle"|"next"|"prev"|"volume"|"stop"

@_ev
class MusicState:
    playing: bool
    track: str = ""
    volume: int = 0

@_ev
class PhonePairing:  # path of a PNG to display
    url: str
    code: str
    qr_png: str

@_ev
class PhoneLinked:
    linked: bool

@_ev
class ChatCleared:
    pass

@_ev
class ConfigChanged:
    keys: frozenset

@_ev
class CrashReported:
    summary: str

@_ev
class ShuttingDown:
    pass


# ---- UI (or phone) -> backend ---------------------------------------------

@_ev
class UserText:  # "ui" | "phone"
    text: str
    source: str = "ui"

@_ev
class FileAttached:
    path: str

@_ev
class Interrupt:
    pass

@_ev
class SetMuted:
    muted: bool

@_ev
class ToggleAwake:
    pass

@_ev
class PttHeld:
    down: bool

@_ev
class ConfirmAnswered:
    key: str
    accepted: bool

@_ev
class ApiKeySaved:
    pass

@_ev
class RetryRequested:
    pass

@_ev
class EnrolVoiceRequested:
    pass

@_ev
class EnrolVoiceProgress:
    step: int
    total: int
    message: str
    done: bool = False
    ok: bool = False

@_ev
class PairPhoneRequested:
    pass

@_ev
class QuitRequested:
    pass
