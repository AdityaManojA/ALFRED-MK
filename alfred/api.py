"""Service Protocols, the Services bag and the live-link types. Packages talk to
each other only through these names."""
from __future__ import annotations

import datetime as dt
from dataclasses import dataclass, field
from typing import Any, AsyncIterator, Callable, Protocol, Sequence
from alfred import AlfredError

# ---- session (implemented by alfred.session.session.Session, W07) -------------
class SessionAPI(Protocol):
    def say(self, text: str, *, tag: str = "ANNOUNCE", key: str = "", priority: int = 5,
            ttl_s: float = 120.0, tools_allowed: bool = False,
            needs_awake: bool = False) -> None:
        """Queue an app prompt. Thread-safe, returns at once, never interrupts speech.
        tag 'ANNOUNCE' sends '[ANNOUNCE] Tell the user this now, in one short sentence:
        <text>'; any other tag sends '[<tag>] <text>'. Same non-empty key replaces a
        queued prompt. Offline or expired: shown as a Toast instead."""
    def send_user_text(self, text: str, *, source: str = "ui") -> None: ...
    def send_image(self, jpeg: bytes, note: str) -> None: ...
    def interrupt(self) -> None: ...
    def sleep(self, reason: str = "") -> None: ...
    def wake(self, reason: str = "") -> None: ...
    def reconnect(self, reason: str, *, fresh: bool = False) -> None: ...
    def request_shutdown(self) -> None: ...
    def clear_chat(self) -> None: ...            # fresh session, ChatCleared published
    def state(self) -> str: ...                  # one of bus.STATES
    def is_awake(self) -> bool: ...
    def is_busy(self) -> bool: ...               # model turn, tool running or user speaking
    def seconds_since_user(self) -> float: ...   # since the last real user input
    def hold_prompts(self, seconds: float) -> None: ...

# ---- audio (W04, W05) -------------------------------------------------------
class AudioIn(Protocol):
    def open(self, on_chunk: Callable[[bytes, float], None]) -> None:
        """16 kHz int16 mono, 512-sample blocks. on_chunk(pcm, level 0..1) runs on the
        audio thread. Opening twice is a no-op; a failure publishes AudioStatus(ok=False)
        and retries only on reopen()."""
    def close(self) -> None: ...
    def reopen(self) -> None: ...                # after a device change; keeps on_chunk
    def is_open(self) -> bool: ...
    def add_tap(self, fn: Callable[[bytes], None]) -> Callable[[], None]: ...
    def device_name(self) -> str: ...

class AudioOut(Protocol):
    def open(self) -> None: ...
    def close(self) -> None: ...
    def reopen(self) -> None: ...
    def play(self, pcm: bytes) -> None:          # 24 kHz int16 mono; never blocks
        ...
    def flush(self) -> None: ...                 # drop everything queued, now
    def pending_s(self) -> float: ...            # queued audio plus device latency
    def idle_since(self) -> float | None: ...  # monotonic time the ring ran dry; None while playing
    def on_drained(self, fn: Callable[[], None]) -> None: ...   # called once per drain, any thread
    def add_tap(self, fn: Callable[[bytes], None]) -> Callable[[], None]: ...
    def device_name(self) -> str: ...

class WakeListener(Protocol):
    def start(self, on_wake: Callable[[float], None]) -> None: ...   # on_wake(score), wake thread
    def stop(self) -> None: ...
    def feed(self, pcm: bytes) -> None: ...      # from the audio thread; drops oldest beyond 60
    def status(self) -> str: ...                 # "ready" | "loading" | "off" | "unavailable"

class Ducker(Protocol):
    def duck(self) -> None: ...                  # idempotent; saves previous volumes first
    def restore(self) -> None: ...  # idempotent; also called at boot for a stale state file

# ---- brain (W08) ------------------------------------------------------------
class LLM(Protocol):
    def text(self, prompt: str, *, tier: str = "fast", parts: Sequence[tuple[bytes, str]] = (),
             timeout_s: float = 20.0, default: str = "") -> str:
        """One-shot Gemini call. tier 'fast' | 'smart'. parts are (data, mime) pairs:
        images, audio, PDFs. Never raises; default on any failure."""
    def json(self, prompt: str, *, tier: str = "fast", parts: Sequence[tuple[bytes, str]] = (),
             timeout_s: float = 20.0) -> Any | None: ...
    def search(self, query: str, *, timeout_s: float = 20.0) -> str:
        """Google-grounded answer. '' on failure or while the quota breaker is open."""

class Memory(Protocol):
    def get(self, category: str, key: str) -> str | None: ...
    def save(self, category: str, key: str, value: str) -> str: ...   # returns a sentence
    def forget(self, category: str, key: str) -> bool: ...
    # (category, key, value)
    def search(self, query: str, limit: int = 5) -> list[tuple[str, str, str]]: ...
    def prompt_block(self) -> str: ...
    def add_session_summary(self, summary: str, language: str = "") -> None: ...
    def section(self, name: str, default: Any) -> Any: ...  # raw top-level key, e.g. "monitors"
    def set_section(self, name: str, value: Any) -> None: ...

# ---- services ---------------------------------------------------------------
class Scheduler(Protocol):
    def add(self, name: str, when: dt.datetime, *, recurrence: str = "once",
            action_type: str = "speak", payload: str = "") -> dict: ...   # the stored task
    def cancel(self, id_or_name: str) -> int: ...                     # how many were cancelled
    def tasks(self, *, active_only: bool = True) -> list[dict]: ...
    def due_on(self, day: dt.date) -> list[dict]: ...

class Search(Protocol):
    def web(self, query: str, *, mode: str = "search") -> str: ...    # a spoken-length answer
    # title, url, source, snippet, date
    def news(self, query: str, max_results: int = 5) -> list[dict]: ...

class Mail(Protocol):
    def configured(self) -> bool: ...
    # (total unread, [{sender, subject, snippet}])
    def unread(self, max_count: int = 5) -> tuple[int, list[dict]]: ...

@dataclass(frozen=True)
class Capture:
    jpeg: bytes
    note: str            # "[IMAGE SOURCE: SCREEN CAPTURE]" or "[IMAGE SOURCE: WEBCAM]"
    context: str = ""    # "[WINDOW_CONTEXT] App: ... | Title: ... | Monitor: ..."

class Vision(Protocol):
    def screen(self, monitor: int = 1) -> Capture: ...      # raises AlfredError with the reason
    def camera(self) -> Capture: ...                        # child process; raises AlfredError
    def close_camera(self) -> str: ...
    # text, x, y, w, h (0..1)
    def ocr(self, jpeg: bytes) -> list[tuple[str, float, float, float, float]]: ...

class Video(Protocol):
    # query or URL; returns "Starting <title>."
    def play(self, target: str, *, start_s: float = 0.0) -> str: ...
    def command(self, action: str, value: float = 0.0) -> str: ...
    def status(self) -> dict: ...

class Music(Protocol):
    def command(self, action: str, value: float = 0.0) -> str: ...
    def status(self) -> dict: ...  # {"playing": bool, "track": str, "volume": int}

class Focus(Protocol):
    # {"active": bool, "label": str, "minutes_left": int, "paused": bool}
    def status(self) -> dict: ...

class Watch(Protocol):
    def summary(self) -> str: ...
    def stop_all(self) -> int: ...

class Market(Protocol):
    # {"symbol","display_name","price","change_pct","currency"}
    def quote(self, symbol: str) -> dict | None: ...
    def watches(self) -> list[dict]: ...

class Phone(Protocol):
    def start_pairing(self) -> None: ...  # lazy server start; publishes PhonePairing
    def stop(self) -> None: ...
    def is_linked(self) -> bool: ...

@dataclass
class Services:
    """Filled by alfred.app. Any slot may be None (feature absent or failed to start)."""
    session: SessionAPI | None = None
    audio_in: AudioIn | None = None
    audio_out: AudioOut | None = None
    wake: WakeListener | None = None
    ducker: Ducker | None = None
    llm: LLM | None = None
    memory: Memory | None = None
    scheduler: Scheduler | None = None
    search: Search | None = None
    mail: Mail | None = None
    vision: Vision | None = None
    video: Video | None = None
    music: Music | None = None
    focus: Focus | None = None
    watch: Watch | None = None
    market: Market | None = None
    phone: Phone | None = None
    extra: dict[str, Any] = field(default_factory=dict)      # package-private objects, own prefix

    def need(self, name: str) -> Any:
        """The service, or AlfredError('<Name> is not available right now.')."""
        obj = getattr(self, name, None)
        if obj is None:
            raise AlfredError(f"{name.replace('_', ' ').capitalize()} is not available right now.")
        return obj

# ---- live link (implemented by alfred.session.link.GeminiLink, W07) -----------
@dataclass(frozen=True)
class ToolCall:
    id: str
    name: str
    args: dict

@dataclass(frozen=True)
class LinkSetup:
    api_key: str
    system_prompt: str
    tools: list[dict]
    voice: str = "Charon"
    model: str = "models/gemini-3.1-flash-live-preview"
    resume_handle: str | None = None
    thinking: bool = False
    tier: int = 0                 # 0 full, 1 no proactive audio, 2 no tuning + default media res
    proactive_audio: bool = True
    media_resolution: str = "medium"
    turn_tuning: dict | None = None

# server events, one frozen dataclass each
@dataclass(frozen=True)
class AudioChunk:        pcm: bytes
@dataclass(frozen=True)
class InputText:         text: str            # transcription of the user (fragment)
@dataclass(frozen=True)
class OutputText:        text: str            # transcription of the model (fragment)
@dataclass(frozen=True)
class ToolCalls:         calls: tuple[ToolCall, ...]
@dataclass(frozen=True)
class ToolCancel:        ids: tuple[str, ...]
@dataclass(frozen=True)
class Interrupted:       pass
@dataclass(frozen=True)
class GenerationDone:    pass
@dataclass(frozen=True)
class TurnDone:          pass
@dataclass(frozen=True)
class Resumable:         handle: str
@dataclass(frozen=True)
class GoAway:            time_left_s: float
@dataclass(frozen=True)
class Usage:             total_tokens: int
ServerEvent = (AudioChunk | InputText | OutputText | ToolCalls | ToolCancel | Interrupted
               | GenerationDone | TurnDone | Resumable | GoAway | Usage)

class LinkClosed(Exception):
    """Raised by events() and the send methods when the connection ends.
    .code (int | None) and .reason (str) carry what the server said."""
    def __init__(self, reason: str = "", code: int | None = None) -> None:
        super().__init__(reason)
        self.reason = reason
        self.code = code

class Link(Protocol):
    async def connect(self, setup: LinkSetup) -> None: ...
    def events(self) -> AsyncIterator[ServerEvent]: ...
    # send_realtime_input(audio=Blob(pcm, "audio/pcm"))
    async def send_audio(self, pcm: bytes) -> None: ...
    async def end_audio(self) -> None: ...                         # audio_stream_end=True
    # send_client_content(..., turn_complete=True)
    async def send_text(self, text: str) -> None: ...
    async def send_image(self, jpeg: bytes, note: str) -> None: ...
    async def send_tool_response(self, call: ToolCall, text: str,
                                 scheduling: str | None = None) -> None: ...
    async def close(self) -> None: ...
