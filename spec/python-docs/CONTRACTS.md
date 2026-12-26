# Alfred Mark XI: Contracts

Binding. Code blocks here are the public surface of each module: names,
signatures, field names and literal strings are exact. Foundation builders
implement the bodies marked `...`; everyone else codes against these blocks and
must not change them. If a contract is wrong, stop and report it; do not work
around it in your own package.

Read `docs/ARCHITECTURE.md` first for the reasons.

## 0. Coding rules (apply to every file)

1. **LF line endings**, UTF-8, 4 spaces, max line length 100. Legacy files are
   CRLF; do not copy line endings with the code.
2. `from __future__ import annotations` at the top of every module. Type hints
   on every public function and method.
3. **No module-level side effects.** Importing a module may define names and
   register tools with `@tool`; it may not read a file, open a device, start a
   thread, create a Qt object, touch the network, or log.
4. **Lazy heavy imports.** These are imported only inside the function that
   uses them: `google.genai`, `numpy`, `sounddevice`, `soundfile`, `PyQt6.*`
   (outside `alfred/ui/`), `openwakeword`, `onnxruntime`, `cv2`, `mss`, `PIL`,
   `psutil`, `yt_dlp`, `ddgs`, `pyautogui`, `pyperclip`, `qrcode`, `yaml`,
   `cryptography`, `fastapi`, `uvicorn`, `objc`/`AppKit`/`Foundation`, `pycaw`,
   `pdfplumber`, `pypdf`, `docx`, `pptx`, `openpyxl`, `send2trash`,
   `rapidocr_onnxruntime`, `youtube_transcript_api`. Inside `alfred/ui/`,
   `PyQt6` may be imported at module top; nothing outside `alfred/ui/` and
   `alfred/app.py` imports `alfred.ui`.
5. **No new dependencies.** Only the stdlib and packages already in
   `requirements.txt`. `requirements.txt` stays byte-identical.
6. **Single seams.** `subprocess` is imported only by `alfred/proc.py`.
   `requests` only by `alfred/net.py`. The `google.genai` live API only by
   `alfred/session/link.py`; one-shot calls only by `alfred/llm.py`. `time.sleep`
   in a loop that waits for something is forbidden; use an event, a future or
   `loop.call_at`.
7. **A tool file imports only**: the stdlib; the foundation modules listed in
   section 1; and its own third-party packages lazily. It must not import
   another tool file, `alfred.session.*`, `alfred.audio.*`, `alfred.services.*`,
   `alfred.ui.*`, `alfred.app`, `alfred.llm`, `alfred.memory` or a platform
   implementation. Reach those through `ctx.services`, `ctx.platform`,
   `ctx.bus`.
8. **Every tool returns a short speakable string**: plain sentences, facts
   only, no markdown, no emoji, no "sir", no instruction aimed at the model
   except the documented bracket tags. Under 600 characters unless the user
   asked for a list (hard cap 4,000, applied by the registry). Never `None`.
9. **Errors are sentences.** Raise `AlfredError("what the user should hear")`
   to bail out; the registry returns its text. Any other exception becomes
   `"Tool '<name>' failed: <error>"`. Never let an exception carry a secret.
10. **Writes are atomic** and go through `alfred.store`. Never `open(path, "w")`
    on a user file.
11. **Paths come from `alfred.paths`.** Never `os.getcwd()`, never a path built
    from `__file__` outside `paths.py`, never `Path.home() / ".alfred"`
    directly.
12. **Mocking OS calls.** Tests never patch `subprocess`, `requests` or
    `sounddevice`. They use the fixtures in section 13: `fake_proc`,
    `fake_http`, `fake_platform`, `fake_llm`, `clock`. A test that reaches the
    real network or spawns a real process fails by construction: the autouse
    fakes raise on an unplanned call, and the fixture fails the test at teardown
    even when the tool swallowed that raise.
13. **Tests** run with `pytest -q` from the repo root with no display, mic,
    speaker or network (`QT_QPA_PLATFORM=offscreen`). No test sleeps longer than
    50 ms; use `Tunables.fast()` and the fake clock. No test reads the real home
    directory or the real data root.
14. **Logging**: `log = alfred.log.get(__name__)` inside functions or as a
    module global (creating a logger is not a side effect). No `print`.
15. Comments explain why, in one line. No commented-out code, no TODO without a
    `shortcut:` note saying the limit and when to upgrade.
16. File size: no file over 800 lines. Stay inside your budget in
    ARCHITECTURE.md section 5.

## 1. Foundation modules (the only `alfred.*` imports allowed in a tool file)

`alfred` (`AlfredError`), `alfred.paths`, `alfred.config`, `alfred.store`,
`alfred.bus`, `alfred.log`, `alfred.tunables`, `alfred.proc`, `alfred.net`,
`alfred.cache`, `alfred.guard`, `alfred.api`, `alfred.confirm`, `alfred.tools`,
`alfred.platform` (the Protocol and `PlatformError` only).

```python
# alfred/__init__.py  (complete file)
"""Alfred Mark XI."""
from __future__ import annotations

__version__ = "11.0.0"


class AlfredError(Exception):
    """An error whose message is safe and useful to say to the user."""
```

## 2. `alfred.paths`

```python
# alfred/paths.py
from __future__ import annotations
from pathlib import Path

def set_roots(*, code: Path | None = None, data: Path | None = None,
              home: Path | None = None) -> None:
    """Override roots (tests, settings). Passing None leaves a root unchanged."""
def reset_roots() -> None: ...

def code_root() -> Path:
    """The checkout: assets/, Icons/, models/, config/*.png, config/protocols.yaml."""
def data_root() -> Path:
    """Where the user's config/, memory/ and data/ live. Discovered once, cached."""
def home_root() -> Path:
    """~/.alfred (created on first write, not on call)."""

def discover_data_root() -> Path:
    """First match: $ALFRED_ROOT; ~/.alfred/root.json {"root": ...} if that dir exists;
    code_root() if it has config/api_keys.json; a sibling 'Alfred-Mark-*' dir with
    config/api_keys.json (prefer one that also has memory/long_term.json, then the
    newest api_keys.json); else code_root(). Never the cwd. Reads no file contents."""
def remember_data_root(path: Path) -> None:
    """Write ~/.alfred/root.json atomically and switch data_root() to it."""

# user files under data_root()
def config_file() -> Path          # config/api_keys.json
def memory_file() -> Path          # memory/long_term.json
def clipboard_file() -> Path       # memory/clipboard_history.json
def playlist_file() -> Path        # config/music_playlist.json
def intel_notes_file() -> Path     # config/intel_notes.json
def protocols_files() -> list[Path]
    """Existing files, lowest priority first: code_root()/config/protocols.yaml,
    data_root()/config/protocols.yaml, data_root()/config/users/<safe user>/protocols.yaml."""
def data_file(name: str) -> Path   # data/<name>  e.g. data_file("schedule.json")

# files under home_root()
def store_file(name: str) -> Path  # ~/.alfred/<name>.json
def log_dir() -> Path              # ~/.alfred/logs
def crash_log() -> Path            # ~/.alfred/crashes.log
def voice_profiles_dir() -> Path   # ~/.alfred/voice_profiles
def secrets_file() -> Path         # ~/.alfred/secrets.env  (read only)
def cache_dir() -> Path            # ~/.alfred/cache

# shipped assets under code_root()
def asset(*parts: str) -> Path     # assets/<parts>
def icon(name: str) -> Path        # Icons/<name>
def model(name: str) -> Path       # models/<name>; "alfred.onnx" falls back to code_root()/alfred.onnx
def font_file() -> Path            # assets/fonts/PlusJakartaSans[wght].ttf
def emblem_file() -> Path          # config/batman_logo.png, else config/alfred_bg.png
```

`data/` file names in use: `schedule.json`, `watchlist.json`, `ui_state.json`,
`duck_state.json`, `focus_ledger.json`, `claude_session.json`,
`claude_tools.json`.

## 3. `alfred.config`

```python
# alfred/config.py
from __future__ import annotations
from pathlib import Path
from typing import Any, Callable

DEFAULTS: dict[str, Any] = {
    "assistant_name": "Alfred", "user_name": "",
    "voice_name": "Charon",                 # Charon | Puck | Kore | Fenrir | Aoede
    "wake_word_enabled": True, "push_to_talk_enabled": False,
    "clipboard_monitor_enabled": False, "thinking_enabled": False,
    "turn_tuning": {"enabled": False, "silence_ms": 550, "prefix_ms": 150,
                    "end_sensitivity": "high", "start_sensitivity": "default"},
    "proactive_audio": True, "media_resolution": "medium",
    "morning_brief_enabled": False, "proactive_checkins": False,
    "system_alerts": False, "wellbeing_remarks": False,
    "input_device": "", "output_device": "", "camera_index": 0,
    "ui_frosted": True, "debug_timestamps": False,
    "suppress_other_media": True, "video_play_destination": "app",
    "city": "", "global_hotkey": "", "start_at_login": False,
}
SECRET_WORDS = ("key", "secret", "token", "password")   # substrings of key names
VOICES = ("Charon", "Puck", "Kore", "Fenrir", "Aoede")

class Config:
    """The one settings object. Thread-safe. Values returned are deep copies."""
    def __init__(self, path: Path | None = None) -> None:
        """path defaults to paths.config_file(). Reads nothing until first use."""
    @property
    def path(self) -> Path: ...
    def get(self, key: str, default: Any = None) -> Any:
        """File value, else DEFAULTS[key], else default. Re-reads the file when
        (mtime_ns, size) changed. A missing or unparsable file reads as {}."""
    def all(self) -> dict[str, Any]: ...
    def set(self, key: str, value: Any) -> None: ...
    def update(self, changes: dict[str, Any]) -> None:
        """Read-modify-write under an RLock, atomic, indent=4, unknown keys kept.
        Calls every on_change listener with the frozenset of changed keys.
        Never writes when nothing changed. An unparsable file is first set aside as
        'api_keys.damaged-<time_ns>.json'; a file that cannot be read raises OSError."""
    def remove(self, key: str) -> None: ...
    def on_change(self, fn: Callable[[frozenset[str]], None]) -> None: ...
    def api_key(self) -> str:
        """gemini_api_key, GEMINI_API_KEY, api_key from the file, then
        os.environ['GEMINI_API_KEY']. '' when none. Stripped."""
    def exists(self) -> bool: ...
    def is_secret(self, key: str) -> bool: ...
    def secret_values(self) -> list[str]:
        """Every non-empty string stored under a secret-named key (for redaction)."""

    # typed conveniences (all go through get)
    @property
    def assistant_name(self) -> str: ...
    @property
    def user_name(self) -> str: ...
    @property
    def voice_name(self) -> str: ...
    def flag(self, key: str) -> bool: ...
    def turn_tuning(self) -> dict[str, Any]:
        """Validated: silence_ms clamped 200..3000, prefix_ms 0..1000."""

def get_config() -> Config:
    """Process-wide instance, created on first call."""
def set_config(cfg: Config | None) -> None:
    """Tests and app boot."""
```

Other key names read by packages (never invent new spellings): `spotify_client_id`,
`spotify_client_secret`, `spotify_redirect_uri`, `spotify_refresh_token`,
`spotify_access_token`, `gmail_user`, `gmail_app_password`, `claude_workdir`,
`claude_allowed_tools`, `claude_model`, `default_city`, `app_icon`,
`streaming`, `os_system`. A package that needs a new setting adds it under its
own prefix (`phone_*`, `focus_*`) and lists it in its test.

## 4. `alfred.store`

```python
# alfred/store.py
from __future__ import annotations
from pathlib import Path
from typing import Any, Callable, TypeVar
T = TypeVar("T")

MAX_UNDO = 10

def atomic_write_text(path: Path, text: str) -> None:
    """mkdir parents; write '<name>.tmp-<pid>' beside it; flush+fsync; os.replace.
    PermissionError is retried 5 times, 50 ms apart. Leaves no temp file behind."""
def atomic_write_json(path: Path, obj: Any, *, indent: int = 2) -> None:
    """ensure_ascii=False, trailing newline."""
def read_json(path: Path, default: T, *, quarantine: bool = False,
              encoding: str = "utf-8") -> T:
    """Parsed value, or a deep copy of default when the file is missing, unparsable
    or not the same top-level type as default. With quarantine=True a damaged file
    is renamed '<stem>.damaged-<time_ns><suffix>' first. A file that exists but
    cannot be read (any other OSError) raises, here and in load/change: reading it
    as empty would let the next save wipe it. Always the disk, never use()'s backend."""

def load(name: str, default: T) -> T:
    """Named store ~/.alfred/<name>.json. Always a deep copy. Quarantines damage."""
def change(name: str, default: T, edit: Callable[[T], Any], label: str = "") -> Any:
    """Under one RLock: load, deep-copy, edit(data) mutates in place, save only if
    changed, push an undo entry restoring the previous snapshot when label is set.
    Returns what edit returned. label is cut to 120 chars."""
def load_file(path: Path, default: T) -> T: ...
def change_file(path: Path, default: T, edit: Callable[[T], Any], label: str = "",
                *, indent: int = 2) -> Any:
    """Same semantics for a file outside ~/.alfred (schedule, watchlist, notes)."""

def push_undo(label: str, fn: Callable[[], str]) -> None:
    """fn() undoes one action and returns a sentence. Stack depth MAX_UNDO, LIFO."""
def undo() -> str:
    """Runs the newest entry. 'Nothing to undo.' when empty. Never raises."""
def undo_labels() -> list[str]: ...
def clear_undo() -> None: ...

class Backend:
    """Storage seam. DiskBackend is the default; tests install FakeStore."""
    def read(self, path: Path) -> Any: ...      # raises FileNotFoundError / ValueError
    def write(self, path: Path, obj: Any, indent: int) -> None: ...
class DiskBackend(Backend): ...
def use(backend: Backend | None) -> None:
    """Swap the backend for load/change/load_file/change_file. None restores disk."""
```

Store names and shapes in use (existing user data; do not change):

| name | shape |
|---|---|
| `lists` | `{list_name: [{"text": str, "done": bool}]}`; default list `"to-do"` |
| `habits` | `{habit: ["YYYY-MM-DD", ...]}` |
| `expenses` | `[{"date", "amount": float, "category": str, "note": str, "currency": str}]` |
| `budgets` | `{category: {"amount": float, "currency": str}}` |
| `subscriptions` | `{title: {"amount", "every": "week|month|quarter|year", "first": "YYYY-MM-DD", "currency"}}` |
| `dates` | `[{"title", "date": "YYYY-MM-DD", "yearly": bool, "year_known": bool}]` |
| `journal`, `goals`, `flashcards`, `loans`, `health`, `snippets`, `calendar` | exact shapes in survey `data.md` section 3 |

## 5. `alfred.bus`

```python
# alfred/bus.py
from __future__ import annotations
from dataclasses import dataclass
from typing import Any, Callable

Post = Callable[[Callable[[], None]], Any]   # schedules a thunk on the subscriber's thread

class Bus:
    """In-process publish/subscribe. publish() is safe from any thread and never
    raises. A handler exception is logged with the event type and swallowed
    (re-raised when ALFRED_STRICT=1)."""
    def subscribe(self, etype: type, handler: Callable[[Any], None], *,
                  post: Post | None = None) -> Callable[[], None]:
        """Returns an unsubscribe function. post=None: the handler runs on the
        publisher's thread, inline. UI code passes alfred.ui.app.qt_post; loop code
        passes loop.call_soon_threadsafe."""
    def publish(self, event: Any) -> None: ...
    def has_subscribers(self, etype: type) -> bool: ...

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
class StateChanged:      state: str                      # one of STATES
@_ev
class LinkStatus:        status: str; detail: str = ""; retry_in_s: float = 0.0
                         # status: "connecting" | "online" | "offline"
@_ev
class Transcript:        role: str; text: str; final: bool = False
                         # role: "user" | "alfred" | "system". Non-final replaces the
                         # previous non-final line of the same role.
@_ev
class Toast:             text: str; level: str = "info"  # "info" | "warn" | "error"
@_ev
class ShowContent:       title: str; text: str           # scrollable text panel
@_ev
class ShowImage:         path: str; caption: str = ""; index: int = 0; total: int = 1
@_ev
class CloseImage:        pass
@_ev
class ConfirmRequested:  key: str; title: str; detail: str; timeout_s: float
@_ev
class ConfirmClosed:     key: str; outcome: str          # "yes" | "no" | "expired"
@_ev
class NeedsSetup:        reason: str                     # "missing_key" | "invalid_key"
@_ev
class AudioStatus:       input_name: str; output_name: str; ok: bool; detail: str = ""
@_ev
class MicMuted:          muted: bool
@_ev
class WakeStatus:        status: str                     # "ready" | "loading" | "off" | "unavailable"
@_ev
class RemindersChanged:  count: int; next_text: str = ""
@_ev
class FocusChanged:      active: bool; label: str = ""; ends_at: float = 0.0; paused: bool = False
@_ev
class WatchChanged:      count: int; summary: str = ""
@_ev
class VideoRequested:    url: str; title: str = ""; start_s: float = 0.0; headers: tuple = ()
@_ev
class VideoCommand:      action: str; value: float = 0.0
                         # "pause"|"resume"|"stop"|"seek"|"seek_rel"|"volume"|"fullscreen"
@_ev
class VideoState:        state: str; title: str = ""; position_s: float = 0.0; duration_s: float = 0.0
                         # "loading" | "playing" | "paused" | "stopped" | "error"
@_ev
class MusicCommand:      action: str; value: float = 0.0
                         # "play"|"pause"|"toggle"|"next"|"prev"|"volume"|"stop"
@_ev
class MusicState:        playing: bool; track: str = ""; volume: int = 0
@_ev
class PhonePairing:      url: str; code: str; qr_png: str   # path of a PNG to display
@_ev
class PhoneLinked:       linked: bool
@_ev
class ChatCleared:       pass
@_ev
class ConfigChanged:     keys: frozenset
@_ev
class CrashReported:     summary: str
@_ev
class ShuttingDown:      pass

# ---- UI (or phone) -> backend ---------------------------------------------
@_ev
class UserText:          text: str; source: str = "ui"   # "ui" | "phone"
@_ev
class FileAttached:      path: str
@_ev
class Interrupt:         pass
@_ev
class SetMuted:          muted: bool
@_ev
class ToggleAwake:       pass
@_ev
class PttHeld:           down: bool
@_ev
class ConfirmAnswered:   key: str; accepted: bool
@_ev
class ApiKeySaved:       pass
@_ev
class RetryRequested:    pass
@_ev
class EnrolVoiceRequested: pass
@_ev
class EnrolVoiceProgress:  step: int; total: int; message: str; done: bool = False; ok: bool = False
@_ev
class PairPhoneRequested: pass
@_ev
class QuitRequested:     pass
```

(The `class X: field: type; field: type` one-liners above are shorthand for
normal dataclass bodies, one field per line.)

Settings are not events: the UI calls `config.set(...)`; `alfred.app` forwards
`Config.on_change` as `ConfigChanged(keys)`. Reactions: `voice_name`,
`thinking_enabled`, `proactive_audio`, `media_resolution`, `turn_tuning`,
`assistant_name`, `user_name` -> one voluntary reconnect; `input_device`,
`output_device` -> audio reopen only; `wake_word_enabled` -> wake thread
start/stop; `ui_frosted` -> window; `global_hotkey`, `push_to_talk_enabled` ->
hotkey; `start_at_login` -> `platform.set_autostart`.

## 6. Small foundation modules

```python
# alfred/log.py
import logging
from typing import Any, Callable
def setup(*, debug: bool = False) -> None:
    """Idempotent. Rotating file ~/.alfred/logs/alfred.log (2 MB x 3), format
    '%(asctime)s %(levelname).1s %(name)s %(message)s'. stderr handler when debug
    or ALFRED_DEBUG=1. Installs the redaction filter."""
def get(name: str) -> logging.Logger:
    """A logger under 'alfred' ('tools.money' -> 'alfred.tools.money'), so setup()'s
    handlers, which sit on the 'alfred' logger and not the root, see it."""
def event(logger: logging.Logger, what: str, **fields: object) -> None:
    """One line: 'what key=value key=value'. Values repr'd, cut to 200 chars."""
def redact(text: str) -> str:
    """Replaces every Config.secret_values() occurrence of 4 or more characters and
    anything matching AIza[0-9A-Za-z_-]{20,} / sk-[A-Za-z0-9]{20,} with '***'."""
def install_crash_handler(on_crash: Callable[[str], Any] | None = None) -> None:
    """sys.excepthook, threading.excepthook. Appends a redacted traceback to
    paths.crash_log() and calls on_crash(summary). Never raises."""
def loop_exception_handler(loop: Any, context: dict[str, Any]) -> None: ...
STRICT: bool      # os.environ.get("ALFRED_STRICT") == "1", read at call time via strict()
def strict() -> bool: ...
```

```python
# alfred/tunables.py
from dataclasses import dataclass, replace

@dataclass(frozen=True)
class Tunables:
    # audio
    mic_rate: int = 16000;  mic_block: int = 512;  out_rate: int = 24000
    speech_level: float = 0.03;  hangover_s: float = 1.2;  preroll_chunks: int = 16
    mic_backlog: int = 40;  reply_hold_s: float = 0.5;  echo_tail_s: float = 0.25
    out_latency_s: float = 0.08;  out_prebuffer_bytes: int = 7200;  out_queue_s: float = 30.0
    # session
    keepalive_s: float = 20.0;  stale_turn_s: float = 20.0;  user_quiet_s: float = 0.25
    prompt_turn_cap_s: float = 120.0;  auto_sleep_s: float = 15.0;  wake_holdoff_s: float = 3.0
    goodbye_start_s: float = 3.0;  goodbye_finish_s: float = 8.0
    # reconnect
    backoff_base_s: float = 0.5;  backoff_cap_s: float = 30.0;  backoff_jitter: float = 0.2
    lived_reset_s: float = 30.0;  storm_connects: int = 6;  storm_window_s: float = 60.0
    storm_hold_s: float = 60.0;  storm_hold_cap_s: float = 300.0;  policy_delay_s: float = 60.0
    # tools
    tool_pool: int = 4;  tool_timeout_s: float = 30.0;  calls_per_epoch: int = 12
    suppressed_before_reset: int = 3;  confirm_timeout_s: float = 90.0
    result_cap_chars: int = 4000
    # wake word
    wake_threshold: float = 0.038;  wake_frames: int = 2;  wake_rms_min: float = 50.0
    wake_cooldown_s: float = 1.2
    # proactive
    checkin_silence_s: float = 900.0;  checkin_cooldown_s: float = 1200.0
    alert_cooldown_s: float = 300.0

    @classmethod
    def fast(cls) -> "Tunables":
        """Every wait divided by 100 (minimum 1 ms) for tests: each *_s field except
        out_queue_s, which is a buffer length, not a wait."""
```

```python
# alfred/proc.py   -- the ONLY module that imports subprocess
from dataclasses import dataclass
from typing import Mapping, Sequence

@dataclass(frozen=True)
class ProcResult:
    code: int; out: str; err: str
    @property
    def ok(self) -> bool: ...

def run(argv: Sequence[str], *, timeout: float = 10.0, input: str | bytes | None = None,
        env: Mapping[str, str] | None = None, cwd: str | None = None,
        binary: bool = False) -> ProcResult:
    """Never shell=True. Never raises: a missing program (or empty argv) gives code
    127, a timeout code 124 with err='timeout' (the child is killed), any other OS
    error 126. Hidden window on Windows. With binary=True, out is bytes."""
def spawn(argv: Sequence[str], *, env: Mapping[str, str] | None = None,
          cwd: str | None = None) -> int:
    """Detached, no pipes. Returns the pid, or 0 on failure."""
def which(name: str) -> str | None:
    """Path of a program, or None. A test backend that has which() answers instead."""
def osascript(script: str, *args: str, timeout: float = 10.0) -> ProcResult:
    """macOS: script on stdin, args as argv (never interpolated into the script)."""
def launches() -> int:
    """Count of run+spawn calls since start (idle-budget test)."""
def use(backend) -> None:
    """Tests: backend has run(argv, **kw) -> ProcResult and spawn(argv, **kw) -> int,
    and optionally which(name) -> str | None. None restores real processes."""
```

```python
# alfred/net.py   -- the ONLY module that imports requests
from dataclasses import dataclass
from typing import Any, Mapping
from alfred import AlfredError

class NetError(AlfredError):
    """Message is speakable: 'I could not reach <host>.' / '<host> answered 503.'"""

UA = "Alfred/11 (personal assistant)"

@dataclass
class Response:
    status: int
    text: str = ""
    content: bytes = b""
    def json(self) -> Any: ...

def get_json(url: str, *, params: Mapping[str, Any] | None = None,
             headers: Mapping[str, str] | None = None, timeout: float = 8.0) -> Any: ...
def get_text(url: str, *, params=None, headers=None, timeout: float = 8.0) -> str: ...
def get_bytes(url: str, *, params=None, headers=None, timeout: float = 15.0,
              max_bytes: int = 20_000_000) -> bytes: ...
def post_json(url: str, *, json: Any = None, data: Mapping[str, Any] | None = None,
              headers=None, timeout: float = 10.0) -> Any: ...
def request(method: str, url: str, *, params=None, json=None, data=None, headers=None,
            timeout: float = 10.0, max_bytes: int | None = None) -> Response:
    """Does not raise on 4xx/5xx; the four helpers above do (NetError). Raises
    NetError when the host cannot be reached (any OSError, which covers every
    requests error) or the body is larger than max_bytes."""
def use(backend) -> None:
    """Tests: backend.request(method, url, **kw) -> Response. None restores requests."""
```

```python
# alfred/cache.py   -- in-memory TTL cache, thread-safe
def key(namespace: str, **parts: object) -> str: ...     # 'ns:k=v|k=v', keys sorted
def get(k: str) -> object | None: ...
def put(k: str, value: object, ttl_s: float) -> None: ...
def invalidate(prefix: str) -> int: ...
def clear() -> None: ...
```

```python
# alfred/guard.py   -- path policy, used by file-touching tools only
from pathlib import Path
def resolve(path: str, *, base: Path | None = None) -> Path:
    """Expands ~ and the shortcuts desktop, downloads, documents, pictures, music,
    videos, home (also 'desktop/sub/file'). Relative paths resolve against base or
    ~/Desktop. Never against the cwd."""
def check_read(path: str | Path) -> Path:
    """Resolved path. AlfredError('I am not allowed to open that.') for anything
    inside ~/.ssh, ~/.gnupg, keychains, ~/.alfred/secrets.env, or any file named
    api_keys.json (sibling checkouts hold real keys)."""
def check_write(path: str | Path) -> Path:
    """As check_read, and the path must be inside the user's home (or a mounted
    volume under /Volumes) and outside ~/Library, the data root's config/ and
    memory/, and the code root. AlfredError('I am not allowed to write there.')."""
def is_protected_root(path: Path) -> bool:
    """Home, Desktop, Documents, Downloads, /, a volume root: never deletable."""
```

## 7. `alfred.tools`: the tool API

### 7.1 The module (complete; F2 copies it verbatim)

```python
# alfred/tools/__init__.py
"""Tool registry. The only API a tool file needs."""
from __future__ import annotations

import importlib
import logging
import pkgutil
import re
import sys
import threading
from dataclasses import dataclass, field
from typing import Any, Callable

from alfred import AlfredError

ToolError = AlfredError
SCHEDULING = ("WHEN_IDLE", "SILENT", "INTERRUPT")
_NAME = re.compile(r"^[a-zA-Z_][a-zA-Z0-9_]{0,63}$")
_log = logging.getLogger("alfred.tools")


# ---- schema helpers (Gemini function-declaration dialect, upper-case types) ----
def S(description: str = "") -> dict:
    return {"type": "STRING", "description": description}


def N(description: str = "") -> dict:
    return {"type": "NUMBER", "description": description}


def I(description: str = "") -> dict:  # noqa: E743
    return {"type": "INTEGER", "description": description}


def B(description: str = "") -> dict:
    return {"type": "BOOLEAN", "description": description}


def A(description: str = "", items: dict | None = None) -> dict:
    return {"type": "ARRAY", "items": items or {"type": "STRING"}, "description": description}


# ---- argument helpers (the model sends loose types; never trust them) ----
def arg_str(args: dict, key: str, default: str = "") -> str:
    v = args.get(key)
    return default if v is None else str(v).strip()


def arg_num(args: dict, key: str, default: float = 0.0) -> float:
    v = args.get(key)
    if v is None or v == "":
        return default
    try:
        return float(str(v).replace(",", ""))
    except ValueError:
        raise ToolError(f"'{v}' is not a number.") from None


def arg_int(args: dict, key: str, default: int = 0) -> int:
    return int(arg_num(args, key, float(default)))


def arg_bool(args: dict, key: str, default: bool = False) -> bool:
    v = args.get(key)
    if v is None:
        return default
    if isinstance(v, str):
        return v.strip().lower() in ("true", "1", "yes", "on")
    return bool(v)


def choice(args: dict, key: str, allowed: tuple[str, ...], default: str = "") -> str:
    """Lower-cased value of args[key], which must be one of allowed."""
    v = arg_str(args, key, default).lower().replace(" ", "_").replace("-", "_")
    if v not in allowed:
        raise ToolError(f"Unknown {key} '{v}'. Use one of: {', '.join(allowed)}.")
    return v


@dataclass(frozen=True)
class ToolResult:
    text: str
    silent: bool = False        # reply goes with SILENT scheduling; the model stays quiet
    quiet_s: float = 0.0        # hold app prompts back this long afterwards (music just started)
    image: bytes | None = None  # JPEG shown to the model right after the tool response
    image_note: str = ""        # e.g. "[IMAGE SOURCE: SCREEN CAPTURE]"
    then: str = ""              # "" | "sleep" | "shutdown" | "clear_chat": after the reply


@dataclass
class ToolContext:
    config: Any                 # alfred.config.Config
    bus: Any                    # alfred.bus.Bus
    services: Any               # alfred.api.Services
    platform: Any               # alfred.platform.Platform
    confirm_gate: Any = None    # alfred.confirm.Confirm
    log: logging.Logger = _log
    cancel: threading.Event = field(default_factory=threading.Event)
    attached_file: str = ""     # last file the user dropped on the window
    call_tool: Callable[[str, dict], str] | None = None  # run another tool (routines only)

    def say(self, text: str, *, key: str = "") -> None:
        """Speak later, when the conversation is idle. Never interrupts."""
        session = getattr(self.services, "session", None)
        if session is not None:
            session.say(text, key=key)
        else:
            self.toast(text)

    def show(self, title: str, text: str) -> None:
        from alfred.bus import ShowContent
        self.bus.publish(ShowContent(title, text))

    def toast(self, text: str, level: str = "info") -> None:
        from alfred.bus import Toast
        self.bus.publish(Toast(text, level))

    def confirm(self, key: str, title: str, detail: str, run: Callable[[], str]) -> str:
        """Park a destructive action behind the on-screen Yes/No. Return this value
        from the tool unchanged."""
        if self.confirm_gate is None:
            return "I cannot do that without the on-screen confirmation."
        return self.confirm_gate.request(key, title, detail, run)


@dataclass(frozen=True)
class ToolSpec:
    name: str
    description: str
    params: dict[str, dict]
    required: tuple[str, ...]
    fn: Callable[[dict, ToolContext], "str | ToolResult"]
    blocking: bool = True                # False -> declared NON_BLOCKING
    scheduling: str | None = None        # one of SCHEDULING
    platforms: tuple[str, ...] = ()      # sys.platform values; empty = everywhere
    timeout_s: float = 30.0              # after this the reply is "Still working on ..."
    repeat: int = 1                      # identical calls allowed per user request
    once_per_request: bool = False       # loop-guard key is the name alone
    declare_behavior: bool = False       # True when legacy sent an explicit "behavior"

    def declaration(self) -> dict:
        d: dict[str, Any] = {
            "name": self.name,
            "description": self.description,
            "parameters": {"type": "OBJECT", "properties": dict(self.params),
                           "required": list(self.required)},
        }
        if not self.blocking:
            d["behavior"] = "NON_BLOCKING"
        elif self.declare_behavior:
            d["behavior"] = "BLOCKING"
        return d


class Registry:
    def __init__(self) -> None:
        self._specs: dict[str, ToolSpec] = {}

    def add(self, spec: ToolSpec) -> None:
        if not _NAME.match(spec.name):
            raise ValueError(f"bad tool name: {spec.name!r}")
        if spec.name in self._specs:
            raise ValueError(f"duplicate tool: {spec.name}")
        if spec.scheduling not in (None, *SCHEDULING):
            raise ValueError(f"{spec.name}: bad scheduling {spec.scheduling!r}")
        if set(spec.required) - set(spec.params):
            raise ValueError(f"{spec.name}: required names a missing parameter")
        self._specs[spec.name] = spec

    def get(self, name: str) -> ToolSpec | None:
        return self._specs.get(name)

    def names(self) -> list[str]:
        return sorted(self._specs)

    def declarations(self, platform: str = sys.platform) -> list[dict]:
        return [s.declaration() for _, s in sorted(self._specs.items())
                if not s.platforms or platform in s.platforms]

    def call(self, name: str, args: Any, ctx: ToolContext, *, cap: int = 4000) -> ToolResult:
        """Run one tool. Never raises. No loop guard here: that is the Dispatcher."""
        spec = self._specs.get(name)
        if spec is None:
            return ToolResult(f"Unknown tool: {name}")
        if spec.platforms and sys.platform not in spec.platforms:
            return ToolResult(f"{name} is not available on this system.")
        args = {k: v for k, v in (args if isinstance(args, dict) else {}).items()
                if v is not None}
        missing = [k for k in spec.required if k not in args or args[k] == ""]
        if missing:
            return ToolResult(f"Missing: {', '.join(missing)}.")
        try:
            out = spec.fn(args, ctx)
        except AlfredError as e:
            return ToolResult(str(e) or f"{name} could not do that.")
        except Exception as e:  # a tool must never take the session down
            ctx.log.exception("tool %s failed", name)
            return ToolResult(f"Tool '{name}' failed: {e}")
        if isinstance(out, ToolResult):
            text = (out.text or "Done.")[:cap]
            return out if text == out.text else ToolResult(
                text, out.silent, out.quiet_s, out.image, out.image_note, out.then)
        return ToolResult(str(out).strip()[:cap] if out else "Done.")


registry = Registry()


def tool(*, name: str, description: str, params: dict[str, dict] | None = None,
         required: list[str] | tuple[str, ...] = (), blocking: bool = True,
         scheduling: str | None = None, platforms: tuple[str, ...] = (),
         timeout_s: float = 30.0, repeat: int = 1, once_per_request: bool = False,
         declare_behavior: bool = False) -> Callable:
    """Register fn(args, ctx) as a tool. The function is returned unchanged."""
    def wrap(fn: Callable[[dict, ToolContext], "str | ToolResult"]) -> Callable:
        registry.add(ToolSpec(name, description, dict(params or {}), tuple(required), fn,
                              blocking, scheduling, platforms, timeout_s, repeat,
                              once_per_request, declare_behavior))
        return fn
    return wrap


def discover(package: str = "alfred.tools") -> list[str]:
    """Import every module of the package in sorted order. A module that fails is
    logged and skipped. Returns the names of the failed modules."""
    failed: list[str] = []
    pkg = importlib.import_module(package)
    for info in sorted(pkgutil.iter_modules(pkg.__path__), key=lambda i: i.name):
        if info.name.startswith("_"):
            continue
        try:
            importlib.import_module(f"{package}.{info.name}")
        except Exception:
            _log.exception("tool module %s failed to load", info.name)
            failed.append(info.name)
    return failed
```

### 7.2 Rules for tool authors

- **Schema parity.** Parameter names, types and `required` must equal the
  legacy declaration, checked by `assert_matches_legacy("<name>")` against
  `tests/golden/legacy_tools.json`. Do not add or rename parameters. Do not add
  `enum`. Descriptions may be rewritten: at most 400 characters, say when to
  use the tool, keep the pipe-separated option lists for `action`-style
  parameters.
- Nested schemas: `A()` declares an array of strings. Two legacy arrays hold
  objects and must pass `items=`: `flashcards.cards` (`{"type": "OBJECT",
  "properties": {"question": S(), "answer": S()}, "required": ["question",
  "answer"]}`) and `protocol_engine.steps` (`{"type": "OBJECT"}`); the golden
  file records them under `"items"` and `assert_matches_legacy` compares them
  with descriptions ignored. There is no helper for an object parameter
  (`protocol_engine.variables`): write `{"type": "OBJECT", "description": "..."}`.
- Handlers may read undeclared keys that legacy handlers read (the registry
  passes every non-None key through), but need not.
- `behavior`/`scheduling`: set `blocking=False` for work that can take more than
  about 5 s (ask_claude, browser_task, app_task, dev_agent, code_helper,
  file_processor, flight_finder, web_search, meeting_notes stop, youtube_video
  summarize). Use `scheduling="WHEN_IDLE"` where legacy did (ask_claude,
  audio_core, daily_brief, gmail_manager, market_sentry, show_image_popup,
  spotify_control, update_app_icon, update_daily_briefing, calendar_sync,
  focus_protocol). Set `declare_behavior=True` where legacy declared
  `"behavior": "BLOCKING"` (the golden file records it).
- `once_per_request=True` for: daily_brief, day_review, news_brief,
  system_status, storage_report, go_to_sleep, shutdown_alfred, clear_chat.
- `repeat=N` for transport-style tools: spotify_control 5, computer_settings 5,
  computer_control 10, timer 5, lists 5, browser_control 10, hud_video 5,
  audio_core 5, window_manager 5.
- No tool calls `time.sleep` for more than 0.5 s in total, and none blocks
  waiting for speech. Long waits use the scheduler or `ctx.say` later.
- Bracket tags a tool may return (the system prompt explains them):
  `[CONFIRMATION_PENDING]` (only via `ctx.confirm`), `[VISION_ACTIVE]`,
  `[TOOL_STARTING]`. Tags the session adds itself: `[ALREADY_DONE]`,
  `[ANNOUNCE]`, `[SYSTEM_ALERT]`, `[STARTUP_BRIEFING]`, `[PROACTIVE_CHECK]`,
  `[Background Task Result]`, `[SCREEN MONITOR CHECK]`, `[FILE_UPLOADED]`,
  `[IMAGE SOURCE: WEBCAM]`, `[IMAGE SOURCE: SCREEN CAPTURE]`.

### 7.3 Worked example 1: HTTP + cache (`convert_currency`, lives in `alfred/tools/money.py`)

```python
"""Money tools: expenses, budgets, subscriptions, loans, currency, markets."""
from __future__ import annotations

import datetime as dt

from alfred import cache, net, store
from alfred.tools import A, N, S, ToolContext, ToolError, arg_num, arg_str, choice, tool


def _code(value: object) -> str:
    code = str(value).strip().upper()
    if len(code) != 3 or not code.isascii() or not code.isalpha():
        raise ToolError(f"'{value}' is not a three-letter currency code.")
    return code


def _rates(base: str) -> dict:
    k = cache.key("fx", base=base)
    data = cache.get(k)
    if data is None:
        data = net.get_json(f"https://open.er-api.com/v6/latest/{base}", timeout=8)
        if not isinstance(data, dict) or data.get("result") != "success":
            raise ToolError(f"I could not get exchange rates for {base}.")
        cache.put(k, data, 3600)
    return data


@tool(
    name="convert_currency",
    description="Converts money between currencies at today's mid-market rate: "
                "'what is 200 dirhams in rupees'. Never estimate a rate yourself.",
    params={
        "amount": N("Default 1."),
        "from_currency": S("ISO code, e.g. AED."),
        "to_currencies": A("ISO codes, e.g. ['INR']."),
    },
    required=["from_currency", "to_currencies"],
)
def convert_currency(args: dict, ctx: ToolContext) -> str:
    base = _code(arg_str(args, "from_currency"))
    raw = args.get("to_currencies") or []
    targets = [_code(t) for t in (raw.split(",") if isinstance(raw, str) else raw)
               if str(t).strip()]
    if not targets:
        raise ToolError("Which currency should I convert to?")
    amount = arg_num(args, "amount", 1.0)
    data = _rates(base)
    rates = data.get("rates", {})
    known = [f"{amount * rates[t]:,.2f} {t}" for t in targets if t in rates]
    unknown = [t for t in targets if t not in rates]
    if not known:
        return f"I have no rate for {', '.join(unknown)}."
    day = str(data.get("time_last_update_utc", ""))[:16].strip() or "today"
    text = (f"{amount:,.2f} {base} = {', '.join(known)} "
            f"(mid-market rate of {day}; banks and cards charge a little more)")
    return text + (f". No rate for {', '.join(unknown)}." if unknown else "")
```

### 7.4 Worked example 2: store + undo + on-screen text (`budgets`, same file)

```python
def _spent(category: str, currency: str) -> float:
    month = dt.date.today().strftime("%Y-%m")
    return sum(
        float(e.get("amount", 0))
        for e in store.load("expenses", [])
        if str(e.get("date", "")).startswith(month)
        and (category == "overall" or e.get("category") == category)
        and (not currency or e.get("currency", "") in ("", currency))
    )


def _budget_line(category: str, b: dict) -> tuple[float, str]:
    limit, cur = float(b["amount"]), b.get("currency", "")
    spent = _spent(category, cur)
    left = limit - spent
    tail = f"{left:,.2f} left" if left >= 0 else f"{-left:,.2f} over"
    return spent / limit, f"{category}: {spent:,.2f} of {limit:,.2f} {cur}, {tail}".replace("  ", " ")


def budget_warning(category: str) -> str:
    """Called by expenses after logging: '' or a sentence when a budget is 80% used."""
    data = store.load("budgets", {})
    lines = [_budget_line(c, data[c]) for c in (category, "overall") if c in data]
    return " ".join(f"Budget watch: {text}." for share, text in lines if share >= 0.8)


@tool(
    name="budgets",
    description="Monthly spending limits per category, measured against the expenses "
                "log: 'set a food budget of 6000', 'how are my budgets'.",
    params={
        "action": S("set | status | remove"),
        "category": S("The same word as in expenses, e.g. 'food'. Leave out for all "
                      "spending together."),
        "amount": N("The limit per month."),
        "currency": S("ISO code if the user said one."),
    },
    required=["action"],
)
def budgets(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", ("set", "status", "remove"), "status")
    category = arg_str(args, "category", "overall").lower() or "overall"
    if action == "set":
        amount = arg_num(args, "amount")
        if not 0 < amount < 1e12:
            raise ToolError("What should the monthly limit be?")
        log = store.load("expenses", [])
        currency = arg_str(args, "currency").upper() or (log[-1].get("currency", "") if log else "")
        store.change("budgets", {},
                     lambda d: d.__setitem__(category, {"amount": amount, "currency": currency}),
                     f"budget for {category}")
        return f"Budget for {category} set to {amount:,.2f} {currency} a month.".replace("  ", " ")
    if action == "remove":
        gone = store.change("budgets", {}, lambda d: d.pop(category, None),
                            f"remove the {category} budget")
        return f"Removed the {category} budget." if gone else f"There is no {category} budget."
    data = store.load("budgets", {})
    if not data:
        return "No budgets are set."
    text = "\n".join(_budget_line(c, b)[1] for c, b in sorted(data.items()))
    ctx.show("Budgets", text)
    return text
```

A destructive action looks like this (from `tools/system.py`):

```python
    def run() -> str:
        ctx.platform.kill_process(pid)
        return f"Closed {label}."
    return ctx.confirm(f"kill_{pid}", f"Force-quit {label}",
                       "Unsaved work in that app will be lost.", run)
```

### 7.5 The test for both examples (`tests/test_tools_money.py`, excerpt)

```python
from __future__ import annotations

import datetime as dt

import alfred.tools.money  # noqa: F401  (registers the tools)
from alfred import store
from alfred.bus import ShowContent

FX = {"result": "success", "time_last_update_utc": "Sat, 26 Dec 2026 00:02:31 +0000",
      "rates": {"INR": 22.7, "USD": 0.27}}


def test_schemas_match_legacy(assert_matches_legacy):
    for name in ("convert_currency", "budgets"):
        assert_matches_legacy(name)


def test_convert_currency_formats_and_caches(call_tool, fake_http):
    fake_http.on("open.er-api.com/v6/latest/AED", json=FX)
    out = call_tool("convert_currency", amount=200, from_currency="aed",
                    to_currencies=["INR", "usd"])
    assert out.startswith("200.00 AED = 4,540.00 INR, 54.00 USD (mid-market rate of Sat, 26 Dec 2026")
    call_tool("convert_currency", from_currency="AED", to_currencies="INR")
    assert len(fake_http.calls) == 1            # second answer came from the cache


def test_convert_currency_rejects_bad_code_without_network(call_tool, fake_http):
    assert "three-letter" in call_tool("convert_currency", from_currency="rupees",
                                       to_currencies=["USD"])
    assert fake_http.calls == []


def test_convert_currency_reports_outage_as_a_sentence(call_tool, fake_http):
    fake_http.on("open.er-api.com", status=503)
    assert "open.er-api.com" in call_tool("convert_currency", from_currency="AED",
                                          to_currencies=["INR"])


def test_budget_set_status_remove_and_undo(call_tool, fake_store, fake_bus):
    today = dt.date.today().isoformat()
    store.change("expenses", [], lambda d: d.append(
        {"date": today, "amount": 4200.0, "category": "food", "note": "", "currency": "INR"}))
    assert call_tool("budgets", action="set", category="Food", amount=6000) == \
        "Budget for food set to 6,000.00 INR a month."
    assert call_tool("budgets", action="status") == \
        "food: 4,200.00 of 6,000.00 INR, 1,800.00 left"
    assert fake_bus.last(ShowContent).title == "Budgets"
    assert call_tool("budgets", action="remove", category="food") == "Removed the food budget."
    store.undo()
    assert "food" in store.load("budgets", {})


def test_budget_needs_an_amount(call_tool, fake_store):
    assert call_tool("budgets", action="set", category="food") == \
        "What should the monthly limit be?"
```

Every tool package's test file must contain, at minimum: one
`assert_matches_legacy` check per tool; the happy path of each action; one
failure of each external seam (network down, program missing, permission
denied) returning a sentence; and, for a confirmed action, a test that nothing
happens before `confirm.resolve(key, True)`.

## 8. `alfred.confirm`

```python
# alfred/confirm.py
from __future__ import annotations
from typing import Callable

PENDING = ("[CONFIRMATION_PENDING] I have put a confirmation on screen for: {title}. "
           "Say ONE short sentence telling the user to press Yes or No on screen. "
           "Do not say it is done and do not call this tool again.")
BUSY = ("There is already a confirmation waiting on screen for: {title}. "
        "Ask the user to answer that one first.")
NO_UI = "I cannot do that without the on-screen confirmation, and no window is open."

class Confirm:
    """One pending confirmation at a time. Only a human click runs the action."""
    def __init__(self, bus, *, timeout_s: float = 90.0,
                 announce: Callable[[str], None] | None = None,
                 timer_factory=None, run_inline: bool = False) -> None:
        """Subscribes to ConfirmAnswered. timer_factory(delay, fn) -> object with
        .start()/.cancel() (default threading.Timer; one-shot, not a poll).
        run_inline=True (tests) runs the accepted action on the calling thread."""
    def request(self, key: str, title: str, detail: str, run: Callable[[], str]) -> str:
        """Returns immediately. NO_UI when nobody subscribes to ConfirmRequested;
        BUSY when another one is pending (the old one is NOT replaced); else publishes
        ConfirmRequested(key, title, detail, timeout_s) and returns PENDING."""
    def pending_title(self) -> str | None: ...
    def resolve(self, key: str, accepted: bool) -> None:
        """Wrong or stale key: ignored. No: ConfirmClosed(key, 'no'), announce
        'Cancelled: <title>.'. Yes: ConfirmClosed(key, 'yes'), then run() on a worker
        thread; its returned sentence (or 'That failed: <error>') goes to announce."""
    def cancel_all(self, outcome: str = "expired") -> None: ...
```

Expiry publishes `ConfirmClosed(key, "expired")` and announces nothing. Esc in
the window answers No. `alfred.app` passes `announce=session.say`.

## 9. `alfred.platform`

```python
# alfred/platform/__init__.py
from __future__ import annotations
import sys
from typing import Callable, Protocol
from alfred import AlfredError

class PlatformError(AlfredError):
    """Speakable. Default text: 'That is not supported on this system.'"""
    def __init__(self, text: str = "That is not supported on this system.") -> None: ...

class Platform(Protocol):
    name: str                                            # "mac" | "windows" | "linux" | "null"
    # apps and windows
    def frontmost(self) -> tuple[str, str]: ...          # (app name, window title); ("", "") unknown
    def on_frontmost_changed(self, fn: Callable[[str, str], None]) -> Callable[[], None]: ...
    def open_app(self, name: str) -> str: ...            # returns the name actually opened
    def open_url(self, url: str, browser: str = "") -> None: ...
    def open_path(self, path: str) -> None: ...
    def reveal(self, path: str) -> None: ...
    def default_browser(self) -> str: ...
    def running_apps(self) -> list[str]: ...
    def quit_app(self, name: str) -> None: ...
    def kill_process(self, pid: int) -> None: ...
    def windows(self) -> list[dict]: ...                 # {"app","title","x","y","w","h","id"}
    def move_window(self, window_id: object, x: int, y: int, w: int, h: int) -> None: ...
    def window_state(self, window_id: object, state: str) -> None: ...   # minimize|maximize|restore|close|fullscreen
    def focus_window(self, title: str) -> bool: ...
    def screen_size(self) -> tuple[int, int]: ...
    can_move_windows: bool
    # sound
    def get_volume(self) -> int | None: ...              # 0..100
    def set_volume(self, percent: int) -> None: ...
    def set_output_muted(self, muted: bool) -> None: ...
    def mic_muted(self) -> bool | None: ...              # OS input mute, no subprocess
    def media_volumes(self) -> dict[str, int]: ...       # {"Spotify": 80}; only running players
    def set_media_volume(self, app: str, percent: int) -> None: ...
    # input
    def paste_text(self, text: str) -> None: ...         # clipboard paste into the focused app, clipboard restored
    def hotkey(self, *keys: str) -> None: ...            # "mod","shift","3"; "mod" is cmd on macOS, ctrl elsewhere
    def press(self, key: str) -> None: ...
    def click(self, x: int, y: int, button: str = "left", count: int = 1) -> None: ...
    def scroll(self, amount: int, horizontal: bool = False) -> None: ...
    # system
    def power(self, action: str) -> None: ...            # lock | sleep_display | restart | shutdown
    def toggle(self, what: str) -> str: ...              # wifi | dark_mode -> "on" | "off"
    def brightness(self, delta: int) -> None: ...
    def set_wallpaper(self, path: str) -> None: ...
    def notify(self, title: str, text: str) -> None: ...
    def trash(self, path: str) -> None: ...
    # app integration
    def register_hotkey(self, combo: str, fn: Callable[[bool], None]) -> Callable[[], None]: ...
        # fn(True) on press, fn(False) on release; returns unregister. "" combo = no-op.
    def set_autostart(self, enabled: bool) -> None: ...
    def autostart_enabled(self) -> bool: ...
    def frost(self, window_handle: int, enabled: bool) -> bool: ...   # native blur; False if unsupported
    def set_app_icon(self, png_path: str) -> bool: ...
    def permissions(self) -> dict[str, bool]: ...        # {"accessibility":..,"automation":..,"microphone":..,"camera":..}
    # macOS automation drivers; None on other systems
    page: object | None                                  # alfred.platform.mac_page module
    ax: object | None                                    # alfred.platform.mac_ax module

def get_platform() -> Platform:
    """Process-wide instance. darwin -> platform.mac.MacPlatform, win32 ->
    platform.windows.WindowsPlatform, linux -> platform.linux.LinuxPlatform; when the
    module is missing, its import fails or its constructor raises ->
    base.BasePlatform (a missing module is silent, any other failure is logged).
    Lazy import."""
def set_platform(p: Platform | None) -> None:
    """Install an instance (tests, boot); None forgets it so the next get builds anew."""
```

`alfred/platform/base.py` defines `class BasePlatform` implementing every
method: queries return the neutral value (`("", "")`, `None`, `[]`, `{}`,
`False`), actions raise `PlatformError`. `open_url` uses `webbrowser.open`;
`open_path`/`reveal` use `proc.spawn` with `open`/`xdg-open`/`explorer` by
`sys.platform`; `trash` uses `send2trash`; `hotkey`/`press`/`click`/`scroll`/
`paste_text` use `pyautogui`/`pyperclip` lazily; `screen_size` uses `pyautogui`
and answers `(0, 0)` when there is no display. In the base class
`on_frontmost_changed` returns a do-nothing unsubscribe, `register_hotkey("")`
returns a do-nothing unregister and a non-empty combo raises, `notify` raises,
`open_url` ignores `browser`, and `paste_text` puts the old clipboard text back
half a second later from a one-shot timer.
The OS modules subclass it and override what they can do natively. The mac
drivers `alfred/platform/mac_page.py` and `mac_ax.py` are plain modules used
only by `tools/browser.py`, `tools/computer.py` (through
`platform.windows`/`move_window`) and `platform/mac.py`; their public functions
are listed in survey `media_hud.md` sections 5 and 8 and must keep those names.
`tools/browser.py` reaches them as `ctx.platform.page` and `ctx.platform.ax`
(attributes that are `None` on other systems).

## 10. `alfred.api`: service Protocols, the `Services` bag, live-link types

Packages talk to each other only through these. The implementing class may
have more methods; callers use only what is listed.

```python
# alfred/api.py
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
    def idle_since(self) -> float | None: ...    # monotonic time the ring ran dry; None while playing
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
    def restore(self) -> None: ...               # idempotent; also called at boot for a stale state file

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
    def search(self, query: str, limit: int = 5) -> list[tuple[str, str, str]]: ...  # (category, key, value)
    def prompt_block(self) -> str: ...
    def add_session_summary(self, summary: str, language: str = "") -> None: ...
    def section(self, name: str, default: Any) -> Any: ...            # raw top-level key, e.g. "monitors"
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
    def news(self, query: str, max_results: int = 5) -> list[dict]: ...  # title, url, source, snippet, date

class Mail(Protocol):
    def configured(self) -> bool: ...
    def unread(self, max_count: int = 5) -> tuple[int, list[dict]]: ...  # (total unread, [{sender, subject, snippet}])

@dataclass(frozen=True)
class Capture:
    jpeg: bytes
    note: str            # "[IMAGE SOURCE: SCREEN CAPTURE]" or "[IMAGE SOURCE: WEBCAM]"
    context: str = ""    # "[WINDOW_CONTEXT] App: ... | Title: ... | Monitor: ..."

class Vision(Protocol):
    def screen(self, monitor: int = 1) -> Capture: ...      # raises AlfredError with the reason
    def camera(self) -> Capture: ...                        # child process; raises AlfredError
    def close_camera(self) -> str: ...
    def ocr(self, jpeg: bytes) -> list[tuple[str, float, float, float, float]]: ...  # text, x, y, w, h (0..1)

class Video(Protocol):
    def play(self, target: str, *, start_s: float = 0.0) -> str: ...  # query or URL; returns "Starting <title>."
    def command(self, action: str, value: float = 0.0) -> str: ...
    def status(self) -> dict: ...

class Music(Protocol):
    def command(self, action: str, value: float = 0.0) -> str: ...
    def status(self) -> dict: ...                            # {"playing": bool, "track": str, "volume": int}

class Focus(Protocol):
    def status(self) -> dict: ...                            # {"active": bool, "label": str, "minutes_left": int, "paused": bool}

class Watch(Protocol):
    def summary(self) -> str: ...
    def stop_all(self) -> int: ...

class Market(Protocol):
    def quote(self, symbol: str) -> dict | None: ...         # {"symbol","display_name","price","change_pct","currency"}
    def watches(self) -> list[dict]: ...

class Phone(Protocol):
    def start_pairing(self) -> None: ...                     # lazy server start; publishes PhonePairing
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
    def __init__(self, reason: str = "", code: int | None = None) -> None: ...

class Link(Protocol):
    async def connect(self, setup: LinkSetup) -> None: ...
    def events(self) -> AsyncIterator[ServerEvent]: ...
    async def send_audio(self, pcm: bytes) -> None: ...            # send_realtime_input(audio=Blob(pcm, "audio/pcm"))
    async def end_audio(self) -> None: ...                         # audio_stream_end=True
    async def send_text(self, text: str) -> None: ...              # send_client_content(..., turn_complete=True)
    async def send_image(self, jpeg: bytes, note: str) -> None: ...
    async def send_tool_response(self, call: ToolCall, text: str,
                                 scheduling: str | None = None) -> None: ...
    async def close(self) -> None: ...
```

## 11. Session internals (contract between W06 and W07)

W06 owns the pure logic; W07 owns the task that drives it. Neither imports
anything from the other beyond these names.

```python
# alfred/session/state.py   (W06)   -- pure; every method takes `now` (monotonic seconds)
from dataclasses import dataclass
from enum import Enum

class Verdict(Enum):   DROP = 0; WAKE = 1; SEND = 2
class SendKind(Enum):
    MIC_AUDIO = 0; USER_TEXT = 1; APP_PROMPT = 2; TOOL_RESPONSE = 3; KEEPALIVE = 4; IMAGE = 5

@dataclass(frozen=True)
class GateView:
    """Immutable snapshot read by the audio thread."""
    muted: bool; awake: bool; wake_enabled: bool; model_turn: bool
    echo_until: float; hold_until: float
    def verdict(self, now: float) -> Verdict: ...      # ARCHITECTURE 7.4, rules 1-5

class TurnState:
    epoch: int                                         # bumped only by real user input
    def __init__(self, t: "Tunables", *, wake_enabled: bool = True) -> None: ...
    # connection
    def on_connecting(self, now: float) -> None: ...
    def on_connected(self, now: float) -> None: ...
    def on_disconnected(self, now: float) -> None: ...  # clears turn, keeps presence and epoch
    # user
    def on_user_speech(self, now: float) -> None: ...   # a sent mic block was above speech level
    def on_user_speech_end(self, now: float) -> None: ...   # starts the reply-incoming hold
    def on_user_transcript(self, now: float) -> None: ...   # first fragment of a turn bumps epoch
    def on_user_text(self, now: float) -> None: ...     # typed, file, phone: bumps epoch, wakes
    # model
    def on_model_audio(self, now: float) -> None: ...
    def on_model_text(self, now: float) -> None: ...
    def on_tool_calls(self, n: int, now: float) -> None: ...
    def on_tool_done(self, now: float) -> None: ...
    def on_interrupted(self, now: float) -> None: ...
    def on_turn_done(self, now: float) -> None: ...     # server said turn complete
    def on_drained(self, now: float, out_latency_s: float) -> None: ...  # speaker ran dry
    def on_prompt_sent(self, now: float, tools_allowed: bool) -> None: ...
    # presence
    def sleep(self, now: float) -> bool: ...            # False if already asleep
    def wake(self, now: float) -> bool: ...
    def set_muted(self, muted: bool) -> None: ...
    def set_wake_enabled(self, on: bool) -> None: ...
    # queries
    def ui_state(self) -> str: ...                      # one of bus.STATES
    def gate(self) -> GateView: ...
    def may_send(self, kind: SendKind, now: float) -> bool: ...   # ARCHITECTURE 7.3
    def foreground_idle(self, now: float) -> bool: ...
    def tools_allowed(self) -> bool: ...                # False during a tools_allowed=False prompt turn
    def model_turn(self) -> bool: ...
    def awake(self) -> bool: ...
    def want_mic_open(self) -> bool: ...                # False when muted, or asleep with wake word off
    def seconds_since_user(self, now: float) -> float: ...
    def next_deadline(self, now: float) -> float | None: ...
    def on_deadline(self, now: float) -> list[str]: ... # subset of ["sleep", "stale_turn", "echo_over", "hold_over", "prompt_cap"]
```

```python
# alfred/session/outbox.py   (W06)
@dataclass(frozen=True)
class AppPrompt:
    text: str; tag: str = "ANNOUNCE"; key: str = ""; priority: int = 5   # 0 = most urgent
    ttl_s: float = 120.0; tools_allowed: bool = False; needs_awake: bool = False
    def wire_text(self) -> str: ...     # see SessionAPI.say

class Outbox:
    def __init__(self, *, cap: int = 8) -> None: ...
    def put(self, p: AppPrompt, now: float) -> None: ...      # same key replaces; over cap drops the
                                                              # lowest-priority oldest and returns it via dropped()
    def pop_ready(self, now: float, *, awake: bool) -> AppPrompt | None: ...  # skips needs_awake when asleep
    def expired(self, now: float) -> list[AppPrompt]: ...     # removes and returns them
    def hold(self, until: float) -> None: ...                 # pop_ready returns None before this time
    def __len__(self) -> int: ...
```

```python
# alfred/session/reconnect.py   (W06)
class FailureKind(Enum):
    VOLUNTARY = 0; SERVER_REFRESH = 1; RESUME_REJECTED = 2; CONFIG_REJECTED = 3
    POLICY = 4; AUTH = 5; NETWORK = 6; UNKNOWN = 7

def classify(exc: BaseException | None, *, voluntary: bool = False) -> FailureKind: ...

@dataclass(frozen=True)
class Decision:
    delay_s: float; drop_handle: bool = False; lower_tier: bool = False
    needs_setup: bool = False; offline_hold: bool = False

class ReconnectPolicy:
    def __init__(self, t: "Tunables", *, rng=None) -> None: ...
    def on_connect_attempt(self, now: float) -> None: ...
    def on_connected(self, now: float) -> None: ...
    def on_closed(self, kind: FailureKind, now: float) -> Decision: ...
    def retry_now(self) -> None: ...                          # RetryRequested clears the hold
    tier: int
```

```python
# alfred/session/dispatch.py   (W06)
@dataclass(frozen=True)
class ToolReply:
    text: str; scheduling: str | None; result: "ToolResult | None"; executed: bool

class Dispatcher:
    def __init__(self, registry, make_ctx: "Callable[[], ToolContext]", t: "Tunables",
                 *, clock=None, on_late_result: "Callable[[str, str], None] | None" = None) -> None: ...
    def run(self, call: "ToolCall", *, epoch: int, tools_allowed: bool = True) -> ToolReply:
        """Blocking; the session calls it in the tool pool. Never raises."""
    def cancel(self, call_id: str) -> None: ...               # sets that call's ctx.cancel
    def suppressed_streak(self) -> int: ...                   # consecutive non-executed calls
    def reset_streak(self) -> None: ...
```

Dispatcher rules, in order:

- **D1** unknown tool -> `"Unknown tool: <name>"`, executed False.
- **D2** `tools_allowed=False` -> `"[ALREADY_DONE] No tool is needed for this.
  Just say it to the user."`, `SILENT`, not executed.
- **D3** the epoch changed since the last call -> clear the ledger and the count.
- **D4** more than `calls_per_epoch` executed calls this epoch -> `"[ALREADY_DONE]
  Too many tool calls for one request. Answer the user with what you have."`,
  not executed.
- **D5** ledger key = name if `once_per_request` else name + canonical JSON of
  args (keys sorted, strings stripped and lower-cased). Seen `repeat` times
  already this epoch -> `"[ALREADY_DONE] <name> already ran for this request.
  Result: <first 300 chars of the earlier result>"`, `SILENT`, not executed.
- **D6** otherwise run `registry.call` with a fresh context. If it exceeds
  `spec.timeout_s`: reply `"Still working on <name>. I will tell you when it is
  done."` and, when it finishes, `on_late_result(name, text)` (the session
  queues `[Background Task Result] <name>: <text>`).
- **D7** scheduling of the reply: `SILENT` if `result.silent`, else
  `spec.scheduling`.
- **D8** every non-executed reply increments the streak; an executed one resets
  it. The session reads `suppressed_streak()` after each reply and, at
  `suppressed_before_reset`, does one `reconnect("tool loop", fresh=True)` and
  resets the streak.

Session rules W07 must implement (each has a test with the fake link):

1. `Session._send` is the only caller of `Link.send_*`; it checks
   `TurnState.may_send` first. A refused app prompt stays in the outbox.
2. Mic path: audio thread -> `GateView.verdict` -> bounded queue (40, drop
   oldest) -> one pump task -> `_send(MIC_AUDIO)`. End of speech sends
   `end_audio()` once.
3. Receive path: `AudioChunk` -> `AudioOut.play` (never awaited);
   `Interrupted` -> `AudioOut.flush()`; `TurnDone` -> wait for
   `AudioOut.on_drained` before the turn is over.
4. `ToolCalls`: each call runs in the pool through `Dispatcher.run`; replies are
   sent in arrival order; a `ToolCancel` id is never answered.
5. `ToolResult.image` is sent with `send_image` right after its tool response.
   `ToolResult.then` runs after the model's reply to that tool has been spoken.
   `ToolResult.quiet_s` calls `Outbox.hold`.
6. Reconnect loop per ARCHITECTURE 7.1. The resume handle lives in memory only.
   Audio devices are opened once, before the first connect, and survive.
7. One `loop.call_at` for `TurnState.next_deadline`. No periodic task except the
   keepalive, which is itself re-armed by `call_at` from the last send time.
8. Every `TurnState.ui_state()` change publishes one `StateChanged`; every
   connect, close and retry publishes `LinkStatus`.
9. Transcripts: fragments are published as non-final `Transcript`; `TurnDone`
   (or the first model output for the user line) publishes the final one.
10. On sleep the session keeps the connection open (cheap resume) but stops
    sending mic audio; when asleep for more than 10 minutes it closes the link
    voluntarily and reconnects on wake with the handle.

## 12. UI contracts

The UI is `alfred/ui/`. Its whole interface to the rest of the app:

```python
# alfred/ui/app.py   (W23)
def qt_post(thunk) -> None:
    """Run thunk on the Qt main thread. Safe from any thread, before or after the
    QApplication exists (queued until it does)."""
def run_ui(bus, config, meter, platform) -> int:
    """Creates QApplication (if none), loads the font, builds MainWindow, Tray and
    Hotkeys, shows the window, runs the event loop, returns the exit code. Must be
    called on the main thread. Publishes QuitRequested when the user quits."""

# alfred/ui/theme.py   (W23)
PALETTE: dict[str, str]          # the grayscale table from survey ui.md section 2, same keys
def font(size_pt: float, weight: int = 400) -> "QFont": ...
def color(name: str, alpha: float = 1.0) -> "QColor": ...
def stylesheet() -> str: ...     # shared QSS for buttons, line edits, scroll bars

# alfred/ui/frost.py   (W23)
def prepare(window) -> None: ... # WA_TranslucentBackground etc.; before the native window exists
def apply(window, platform, enabled: bool) -> bool: ...   # call from every showEvent

# alfred/ui/window.py   (W23)
class MainWindow(QMainWindow):
    def __init__(self, bus, config, meter, platform) -> None: ...
    def overlay_host(self) -> "QWidget": ...   # the central widget overlays are parented to

# alfred/ui/orb.py   (W23)
class Orb(QWidget):
    def __init__(self, bus, config, meter, parent=None) -> None: ...

# alfred/ui/panels.py   (W24) -- each widget subscribes to its own events with qt_post,
# shows/hides itself, and is positioned by the window through place().
class Overlay(QWidget):
    def __init__(self, bus, config, parent) -> None: ...
    def place(self, host_rect: "QRect") -> None: ...   # set own geometry inside the host
    def wants_escape(self) -> bool: ...                # True while visible and closable
    def on_escape(self) -> None: ...                   # close; ConfirmBanner answers No
class ContentPanel(Overlay): ...     # ShowContent
class ConfirmBanner(Overlay): ...    # ConfirmRequested / ConfirmClosed -> ConfirmAnswered
class ToastStrip(Overlay): ...       # Toast, CrashReported
class ImageView(Overlay): ...        # ShowImage / CloseImage
class StatusPills(Overlay): ...      # RemindersChanged, FocusChanged, WatchChanged, MusicState, PhoneLinked

# alfred/ui/settings.py   (W24)
class SetupPanel(Overlay): ...       # NeedsSetup -> writes the key with config.set, publishes ApiKeySaved
class SettingsSheet(Overlay):
    def open(self) -> None: ...      # called by the header button and the tray

# alfred/ui/media.py   (W12)
class VideoView(Overlay): ...        # VideoRequested / VideoCommand -> VideoState
class MusicPlayer(QObject):
    def __init__(self, bus, config, parent=None) -> None: ...   # MusicCommand -> MusicState

# alfred/ui/tray.py, alfred/ui/hotkey.py   (W25)
class Tray(QObject):
    def __init__(self, bus, config, window, settings_sheet) -> None: ...
class Hotkeys(QObject):
    def __init__(self, bus, config, platform, window) -> None: ...   # global hotkey + in-window Ctrl+Space
```

`MainWindow.__init__` constructs, in this order and each inside its own
`try/except` (a broken overlay is logged, never fatal): `Orb`, `ToastStrip`,
`StatusPills`, `ContentPanel`, `ImageView`, `VideoView`, `ConfirmBanner`,
`SettingsSheet`, `SetupPanel`, `MusicPlayer`. It imports them inside
`__init__`. `resizeEvent` calls `place(host.rect())` on each. Esc goes to the
last-created overlay whose `wants_escape()` is true, else publishes
`Interrupt`.

What the window itself does with the bus: subscribes to `StateChanged`,
`LinkStatus`, `Transcript`, `MicMuted`, `AudioStatus`, `ChatCleared`,
`ConfigChanged`, `ShuttingDown`; publishes `UserText`, `FileAttached`,
`Interrupt`, `SetMuted`, `ToggleAwake`, `RetryRequested`. Painting rules:
ARCHITECTURE 8.7.

File attach message the backend sends for `FileAttached(path)`:
`[FILE_UPLOADED] path=<path> | name=<name> | type=<ext> | size=<n> bytes |
Briefly tell the user you have the file and ask what to do with it.`

## 13. Test fakes: `tests/conftest.py` (complete; F2 copies it verbatim)

```python
"""Shared fixtures. No test may touch the real home, network, processes or devices."""
from __future__ import annotations

import copy
import json
import logging
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import pytest

from alfred import bus as bus_mod
from alfred import cache, config, net, paths, proc, store
from alfred.api import Services
from alfred.confirm import Confirm
from alfred.platform import set_platform
from alfred.platform.base import BasePlatform
from alfred.tools import ToolContext, registry

GOLDEN = Path(__file__).parent / "golden" / "legacy_tools.json"
_dumps = json.dumps
_current: dict[str, Any] = {}          # the autouse fakes of the running test


class FakeClock:
    def __init__(self, now: float = 1000.0) -> None:
        self.now = now

    def __call__(self) -> float:
        return self.now

    def advance(self, seconds: float) -> float:
        self.now += seconds
        return self.now


class FakeBus(bus_mod.Bus):
    """A real Bus that also records everything published. Handlers run inline."""
    def __init__(self) -> None:
        super().__init__()
        self.events: list[Any] = []

    def publish(self, event: Any) -> None:
        self.events.append(event)
        super().publish(event)

    def of(self, etype: type) -> list[Any]:
        return [e for e in self.events if isinstance(e, etype)]

    def last(self, etype: type) -> Any:
        found = self.of(etype)
        assert found, f"no {etype.__name__} was published"
        return found[-1]


class FakeStore(store.Backend):
    """In-memory store backend. .files maps path -> JSON-able object."""
    def __init__(self) -> None:
        self.files: dict[Path, Any] = {}
        self.writes = 0

    def read(self, path: Path) -> Any:
        if path not in self.files:
            raise FileNotFoundError(path)
        return copy.deepcopy(self.files[path])

    def write(self, path: Path, obj: Any, indent: int) -> None:
        json.dumps(obj)                       # must be serialisable, like the disk backend
        self.files[path] = copy.deepcopy(obj)
        self.writes += 1


class FakeProc:
    """Replaces alfred.proc. Unplanned commands fail the test."""
    def __init__(self) -> None:
        self.calls: list[list[str]] = []
        self.kw: list[dict] = []              # keywords of each run(), same order as calls
        self.spawned: list[list[str]] = []
        self._plans: list[tuple[tuple[str, ...], proc.ProcResult]] = []
        self.strict = True
        self.missing: set[str] = set()        # programs proc.which() reports as not installed
        self.unplanned: list[str] = []        # checked at teardown: a tool may swallow the raise

    def on(self, *argv_prefix: str, out: str = "", err: str = "", code: int = 0) -> None:
        self._plans.append((argv_prefix, proc.ProcResult(code, out, err)))

    def run(self, argv, **kw) -> proc.ProcResult:
        argv = [str(a) for a in argv]
        self.calls.append(argv)
        self.kw.append(kw)
        for prefix, result in reversed(self._plans):
            if tuple(argv[:len(prefix)]) == prefix:
                return result
        if self.strict:
            self.unplanned.append(f"process {argv}")
            raise AssertionError(f"unplanned process: {argv}")
        return proc.ProcResult(127, "", "not found")

    def which(self, name: str) -> str | None:
        """The bare name (so run([which(x), ...]) still matches a plan), or None."""
        return None if name in self.missing else name

    def spawn(self, argv, **kw) -> int:
        self.spawned.append([str(a) for a in argv])
        return 4242


@dataclass
class FakeResponse:
    status: int = 200
    text: str = ""
    content: bytes = b""
    _json: Any = None

    def json(self) -> Any:
        return self._json if self._json is not None else json.loads(self.text)


class FakeHttp:
    """Replaces alfred.net. Unplanned URLs fail the test."""
    def __init__(self) -> None:
        self.calls: list[tuple[str, str, dict]] = []
        self._plans: list[tuple[str, FakeResponse | Exception]] = []
        self.unplanned: list[str] = []

    def on(self, url_part: str, *, json: Any = None, text: str = "", content: bytes = b"",
           status: int = 200, error: Exception | None = None) -> None:
        body = text or ("" if json is None else _dumps(json))
        self._plans.append((url_part, error or FakeResponse(status, body,
                                                            content or body.encode(), json)))

    def request(self, method: str, url: str, **kw) -> FakeResponse:
        self.calls.append((method.upper(), url, kw))
        for part, planned in reversed(self._plans):
            if part in url:
                if isinstance(planned, Exception):
                    raise planned
                return planned
        self.unplanned.append(f"request {method} {url}")
        raise AssertionError(f"unplanned request: {method} {url}")


def _noop() -> None:
    """What the fake returns as an unsubscribe / unregister function."""


class FakePlatform(BasePlatform):
    """Records every call as (method, args); keyword values are appended to args.
    Queries answer from .answers; an Exception stored there is raised instead."""
    name = "fake"
    page = None
    ax = None
    can_move_windows = True

    def __init__(self) -> None:
        self.calls: list[tuple[str, tuple]] = []
        self.answers: dict[str, Any] = {"get_volume": 50, "frontmost": ("Finder", "Desktop"),
                                        "windows": [], "running_apps": [], "media_volumes": {},
                                        "screen_size": (1440, 900), "toggle": "on",
                                        "open_app": None, "focus_window": True,
                                        "default_browser": "", "permissions": {},
                                        "on_frontmost_changed": _noop, "register_hotkey": _noop}

    def __getattribute__(self, item: str) -> Any:
        attr = object.__getattribute__(self, item)
        if item.startswith("_") or item in ("calls", "answers", "name", "page", "ax", "called",
                                            "can_move_windows") or not callable(attr):
            return attr

        def recorded(*args: Any, **kw: Any) -> Any:
            self.calls.append((item, args + tuple(kw.values())))
            if item in self.answers:
                answer = self.answers[item]
                if isinstance(answer, Exception):
                    raise answer
                return args[0] if answer is None and args else answer
            return None
        return recorded

    def called(self, method: str) -> list[tuple]:
        return [args for name, args in self.calls if name == method]


class FakeLLM:
    def __init__(self) -> None:
        self.prompts: list[str] = []
        self.replies: list[Any] = []          # consumed in order; then .default
        self.default: Any = ""

    def _next(self, prompt: str) -> Any:
        self.prompts.append(prompt)
        return self.replies.pop(0) if self.replies else self.default

    def text(self, prompt: str, **kw) -> str:
        out = self._next(prompt)
        return out if isinstance(out, str) else json.dumps(out)

    def json(self, prompt: str, **kw) -> Any:
        return self._next(prompt) or None

    def search(self, query: str, **kw) -> str:
        return str(self._next(query) or "")


class FakeSession:
    def __init__(self) -> None:
        self.said: list[tuple[str, dict]] = []
        self.actions: list[str] = []
        self.awake = True
        self.busy = False

    def say(self, text: str, **kw) -> None:
        self.said.append((text, kw))

    def send_user_text(self, text: str, **kw) -> None:
        self.actions.append(f"user:{text}")

    def send_image(self, jpeg: bytes, note: str) -> None:
        self.actions.append(f"image:{note}")

    def __getattr__(self, name: str) -> Any:      # interrupt, sleep, wake, reconnect, ...
        def record(*args: Any, **kw: Any) -> None:
            self.actions.append(name)
        return record

    def state(self) -> str:
        return "idle" if self.awake else "sleeping"

    def is_awake(self) -> bool:
        return self.awake

    def is_busy(self) -> bool:
        return self.busy

    def seconds_since_user(self) -> float:
        return 999.0


@pytest.fixture(autouse=True)
def _isolate(tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    """Every test: temp roots, no real processes, no real network, clean globals."""
    (tmp_path / "code").mkdir()
    (tmp_path / "data").mkdir()
    (tmp_path / "home").mkdir()
    (tmp_path / "user").mkdir()
    monkeypatch.setenv("HOME", str(tmp_path / "user"))          # Path.home(), alfred.guard
    monkeypatch.setenv("USERPROFILE", str(tmp_path / "user"))
    paths.set_roots(code=tmp_path / "code", data=tmp_path / "data", home=tmp_path / "home")
    monkeypatch.delenv("GEMINI_API_KEY", raising=False)
    monkeypatch.delenv("ALFRED_ROOT", raising=False)
    monkeypatch.setenv("ALFRED_STRICT", "1")
    fp, fh = FakeProc(), FakeHttp()
    proc.use(fp)
    net.use(fh)
    cache.clear()
    store.clear_undo()
    config.set_config(config.Config())
    _current.update(proc=fp, http=fh)
    yield
    proc.use(None)
    net.use(None)
    store.use(None)
    set_platform(None)
    config.set_config(None)
    paths.reset_roots()
    assert not fp.unplanned + fh.unplanned, f"unplanned calls: {fp.unplanned + fh.unplanned}"


@pytest.fixture
def tmp_paths(tmp_path: Path) -> Path:
    """The temp tree: tmp_paths/'code', /'data', /'home' (~/.alfred), /'user' (the OS home)."""
    return tmp_path


@pytest.fixture
def fake_proc() -> FakeProc:
    return _current["proc"]


@pytest.fixture
def fake_http() -> FakeHttp:
    return _current["http"]


@pytest.fixture
def fake_store() -> FakeStore:
    fs = FakeStore()
    store.use(fs)
    return fs


@pytest.fixture
def fake_bus() -> FakeBus:
    return FakeBus()


@pytest.fixture
def clock() -> FakeClock:
    return FakeClock()


@pytest.fixture
def fake_platform() -> FakePlatform:
    p = FakePlatform()
    set_platform(p)
    return p


@pytest.fixture
def fake_llm() -> FakeLLM:
    return FakeLLM()


@pytest.fixture
def fake_session() -> FakeSession:
    return FakeSession()


@pytest.fixture
def services(fake_llm: FakeLLM, fake_session: FakeSession) -> Services:
    return Services(session=fake_session, llm=fake_llm)


@pytest.fixture
def confirm(fake_bus: FakeBus, fake_session: FakeSession) -> Confirm:
    """A gate with a 'window': something subscribes to ConfirmRequested."""
    fake_bus.subscribe(bus_mod.ConfirmRequested, lambda e: None)
    return Confirm(fake_bus, announce=lambda text: fake_session.say(text),
                   timer_factory=lambda delay, fn: _NoTimer(), run_inline=True)


class _NoTimer:
    def start(self) -> None: ...
    def cancel(self) -> None: ...


@pytest.fixture
def ctx(fake_bus: FakeBus, fake_platform: FakePlatform, services: Services,
        confirm: Confirm) -> ToolContext:
    return ToolContext(config=config.get_config(), bus=fake_bus, services=services,
                       platform=fake_platform, confirm_gate=confirm,
                       log=logging.getLogger("test"))


@pytest.fixture
def call_tool(ctx: ToolContext):
    """call_tool('name', key=value, ...) -> the spoken text. call_tool.result has the
    full ToolResult of the last call."""
    def call(name: str, **args: Any) -> str:
        call.result = registry.call(name, args, ctx)
        return call.result.text
    call.result = None
    return call


def _shape(schema: dict) -> dict:
    """A parameter schema without its descriptions, nested ones included."""
    return {k: ({n: _shape(p) for n, p in v.items()} if k == "properties" else
                _shape(v) if k == "items" else v)
            for k, v in schema.items() if k != "description"}


@pytest.fixture
def assert_matches_legacy():
    """assert_matches_legacy('tool') -> parameter names, types, required, behavior,
    scheduling and nested array items equal the legacy declaration."""
    golden = json.loads(GOLDEN.read_text(encoding="utf-8"))

    def check(name: str) -> None:
        spec = registry.get(name)
        assert spec is not None, f"{name} is not registered"
        want = golden[name]
        got = {k: v["type"] for k, v in spec.params.items()}
        assert got == want["params"], f"{name}: parameters differ from legacy"
        assert sorted(spec.required) == sorted(want["required"]), f"{name}: required differs"
        assert spec.declaration().get("behavior") == want.get("behavior"), f"{name}: behavior"
        assert spec.scheduling == want.get("scheduling"), f"{name}: scheduling"
        for key, items in want.get("items", {}).items():
            assert _shape(spec.params[key].get("items") or {}) == items, f"{name}: items of {key}"
    return check
```

Notes for builders:
- The `confirm` fixture is built with `run_inline=True`, so
  `confirm.resolve(key, True)` runs the parked action before it returns. The key
  is the one the tool passed to `ctx.confirm`.
- Session tests use `tests/fake_link.py` (W06 owns it): a `Link` whose
  `events()` is fed from a script, which records every send and raises
  `AssertionError` if text or mic audio is sent between the first model output
  of a turn and its `TurnDone`/`Interrupted` (the self-interruption invariant),
  or if a tool response is sent for a cancelled or unknown id.
- Audio tests use fake streams defined in `tests/test_audio_io.py` (W04); no
  test opens PortAudio.
- UI tests run with `QT_QPA_PLATFORM=offscreen`, construct widgets, publish
  events through a `FakeBus` with `post=None`, and assert on widget state. They
  never call `exec()`.

## 14. `tests/golden/legacy_tools.json`

Built once by F2 with a throwaway script (not committed) that AST-parses,
without importing or running anything: the `TOOL` dict of every
`Alfred-Mark-IX/actions/*.py`, the `PLUGIN` dict of `plugins/calendar_sync.py`
and `plugins/focus_protocol.py`, and the `TOOL_DECLARATIONS` list in `main.py`.
Shape:

```json
{
  "convert_currency": {
    "params": {"amount": "NUMBER", "from_currency": "STRING", "to_currencies": "ARRAY"},
    "required": ["from_currency", "to_currencies"],
    "behavior": null,
    "scheduling": null,
    "description": "legacy text, for reference only"
  }
}
```

Two entries also have `"items": {"<array parameter>": <schema of one element,
without descriptions>}` (`flashcards`, `protocol_engine`), for the arrays whose
elements are not strings.

It contains exactly the 84 kept tools (ARCHITECTURE 5.2). `sentry_focus` and
`sentry_monitor` use the inline `main.py` declarations. Where `behavior` is
absent in legacy the value is `null`; `"NON_BLOCKING"` in the new code is
allowed to differ from a legacy `null` only for the tools listed in section
7.2, and F2 writes the new value into the golden file for exactly those tools,
with `"behavior_was": null` beside it. The foundation verifier re-derived every
entry from the legacy source with a second, independent script and added the
`"items"` key. Nobody edits this file after that.

## 15. Definition of done for a package

1. Only your files changed. Nothing in the foundation was edited.
2. `python -m pytest tests/test_<yours>.py -q` passes offline, headless, in
   under 10 s.
3. `python -c "import alfred.<your modules>"` loads no heavy module (rule 4).
4. Every tool you own: schema parity test, happy path, one failure per seam.
5. No file over its budget; no `print`; no persona words; LF endings.
6. Your final message lists: files written, tests and their result, any
   contract you found wrong or missing (do not patch around it), and anything
   you skipped.

## 16. Verified facts for builders

Checked by the foundation verifier against the real code on 2026-12-26. Every
line below was observed, not assumed.

**State of the foundation**
- `tests/` passes (113 tests). Sections 2 to 10 match the code name for name
  and parameter for parameter (script-compared); 7.1 and 13 are byte-identical
  to `alfred/tools/__init__.py` and `tests/conftest.py`.
- Examples 7.3 to 7.5 run exactly as printed: found by `discover()`, six tests
  green. `registry.declarations()` is accepted by
  `google.genai.types.FunctionDeclaration` and `LiveConnectConfig`, and so is
  every schema in the golden file.
- Importing `alfred` and every foundation module loads the stdlib only, starts
  no thread and writes no file.
- The golden file holds all 84 legacy tools; an independent AST pass over the
  whole legacy tree found no other declaration except the dropped `my_plugin`.

**Tools**
- Behaviour to copy from the golden file: `blocking=False` for app_task,
  browser_task, code_helper, dev_agent, file_processor, flight_finder,
  meeting_notes, web_search, youtube_video; `blocking=False,
  scheduling="WHEN_IDLE"` for ask_claude; `scheduling="WHEN_IDLE"` alone for
  audio_core, market_sentry, show_image_popup, spotify_control;
  `scheduling="WHEN_IDLE", declare_behavior=True` for calendar_sync,
  daily_brief, focus_protocol, gmail_manager, update_app_icon,
  update_daily_briefing. Everything else: neither.
- `scheduling` is never in the declaration; it lives on `ToolSpec` and travels
  with the tool response.
- clear_chat, close_camera, day_review, go_to_sleep and system_status take no
  parameters: `params={}`.
- `sentry_focus` and `sentry_monitor` follow the inline `main.py` schema, not
  the one in `actions/`; `sentry_focus` has no `from_card`.
- `registry.call` drops arguments whose value is None, answers
  `"Missing: a, b."` itself when a required one is absent or `""`, and turns any
  exception into text. A tool never sees a missing required argument.
- `choice()` lower-cases and turns spaces and hyphens into underscores, so write
  the allowed values lower-case with underscores.
- `arg_int` goes through `float` and truncates; `arg_num` drops thousands commas
  and raises `ToolError` for words.
- `@tool` returns the function unchanged; a test may call it directly as
  `fn({"action": "x"}, ctx)`.
- Registering a name twice raises `ValueError`. `discover()` then skips that
  whole module, but the tools it registered before the error stay. Never
  `importlib.reload` a tool module. Modules starting with `_` are not imported.
- `ctx.say(text)` reaches `services.session.say(text, key=key)`; with no session
  it becomes a `Toast`.

**Test fakes**
- `tests/` has no `__init__.py`: `import conftest` for `FakeBus`, `GOLDEN` and
  the rest, never `tests.conftest`.
- `ALFRED_STRICT=1` in every test: a failing bus handler or config listener
  raises in the publisher. To test the swallow path, set it to `"0"`.
- The OS home is a temp dir too: `Path.home()` is `tmp_paths / "user"`, empty.
  Create `Path.home() / "Desktop"` yourself. `alfred.guard` uses it, so
  `guard.check_write("desktop/x.txt")` passes and anything under
  `tmp_paths / "data"` or `/ "code"` is refused. guard resolves symlinks: on
  macOS compare against `.resolve()`d paths (`/private/var/...`).
- `FakeProc`: a plan matches an argv prefix and the newest matching plan wins,
  so plan the general prefix first and the specific one after it. `calls`
  holds argv lists only, not keywords. `spawn` needs no plan and returns 4242.
  `proc.which(x)` returns `x` unless `fake_proc.missing.add(x)`; it never looks
  at the real PATH. `fake_proc.strict = False` makes unplanned commands answer
  code 127 instead of failing. `proc.osascript(script, *args)` arrives as
  `["osascript", "-", *args]`; the script is `fake_proc.kw[i]["input"]`. Every
  osascript call therefore matches the same plan unless its args differ: when
  different scripts need different answers, install your own backend with
  `proc.use(obj)` (`obj.run(argv, **kw) -> proc.ProcResult`, `obj.spawn`); the
  autouse fixture removes it after the test.
- `FakeHttp`: a plan matches a substring of the URL only (query values passed as
  `params=` are in `fake_http.calls[i][2]["params"]`, not in the URL); newest
  plan wins. Plan failures as `error=ConnectionError()` or `TimeoutError()`:
  only `OSError` subclasses become `NetError`, any other type propagates as is.
- An unplanned process or request raises `AssertionError` inside the tool,
  which `registry.call` turns into text, and then fails the test at teardown.
  If a test triggers one on purpose, clear `fake_proc.unplanned` /
  `fake_http.unplanned` before it ends.
- `FakePlatform` never runs `BasePlatform` code. A method answers
  `answers[name]`, else `None`. A `None` answer echoes the first argument; an
  exception instance stored as the answer is raised
  (`answers["set_volume"] = PlatformError()`). Keyword values are appended to
  the recorded args. `on_frontmost_changed` and `register_hotkey` return a
  callable; read the callback you passed from `called("register_hotkey")[0][1]`.
- `FakeStore` covers `store.load/change/load_file/change_file` only.
  `read_json`, `atomic_write_*` and `Config` always use the (temp) disk.
- The `services` fixture fills `session` and `llm` only. Put your own fake on
  the bag (`services.scheduler = ...`); `services.need("scheduler")` raises
  `AlfredError("Scheduler is not available right now.")` while it is None.
- `FakeSession.said` is a list of `(text, kwargs)`; any other method call is
  recorded by name in `.actions`. `FakeLLM.replies` are consumed in order, then
  `.default`.
- One confirmation at a time: a second `ctx.confirm` before
  `confirm.resolve(...)` answers BUSY.

**Core modules**
- `Config.get(key, default)`: for a key in `DEFAULTS` the `DEFAULTS` value wins
  over the `default` argument (`get("city", "Pune")` is `""`).
- `store.change`: `edit` must mutate the object it is given; its return value is
  handed back, not saved. Nothing is written and no undo entry is pushed when
  the data did not change or `label` is empty. `store.undo()` answers
  `"Undone: <label>"`.
- `atomic_write_*` uses one temp name per process: two threads writing the same
  path directly must share a lock (`store.change*` and `Config` already do).
- `Tunables.fast()` scales the fields ending in `_s` except `out_queue_s`;
  counts, rates, thresholds and `backoff_jitter` are unchanged.
- `net` error texts name the host only: `"I could not reach <host>."`,
  `"<host> answered <status>."`, `"<host> sent an answer I could not read."`,
  `"The file from <host> is too large."`. `post_json` returns `None` for an
  empty body.
- `log.redact` leaves secret values shorter than 4 characters alone.
  `log.get("x")` is the logger `alfred.x`; `caplog` still sees it.
- `Bus` dispatches on the exact event type (no subclasses). Events are frozen
  and slotted: no extra attributes.
- `BasePlatform` actions raise `PlatformError`, an `AlfredError`, so a tool may
  let it escape and the user hears the sentence. `notify` and
  `register_hotkey(<combo>)` raise there too: code that uses them outside a tool
  (toast fallback, `ui/hotkey.py`, `app.py`) must catch `AlfredError`.
  `get_platform()` silently gives a `BasePlatform` until the OS backend exists.

**Not verified**
- Anything on Windows or Linux (hidden windows, detached spawn, the file-lock
  retry, `guard` with drive letters). The real `pyautogui`, `pyperclip`,
  `send2trash` and `webbrowser` calls. A real HTTP request (the `requests` path
  was driven with a stand-in response object, not a socket).
