"""The single settings object over config/api_keys.json."""
from __future__ import annotations

import copy
import os
import threading
from pathlib import Path
from typing import Any, Callable

from alfred import paths, store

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
_MISSING = object()


class Config:
    """The one settings object. Thread-safe. Values returned are deep copies."""
    def __init__(self, path: Path | None = None) -> None:
        """path defaults to paths.config_file(). Reads nothing until first use."""
        self._path = Path(path) if path else None
        self._lock = threading.RLock()
        self._data: dict[str, Any] = {}
        self._sig: tuple[Path, int, int] | None = None
        self._listeners: list[Callable[[frozenset[str]], None]] = []

    @property
    def path(self) -> Path:
        return self._path or paths.config_file()

    def _load(self, quarantine: bool = False) -> dict[str, Any]:
        """The cached file content (not a copy). Caller holds the lock. A missing or
        unparsable file is {}; a locked one raises OSError."""
        path = self.path
        try:
            st = path.stat()
        except FileNotFoundError:
            self._data, self._sig = {}, None
            return self._data
        sig = (path, st.st_mtime_ns, st.st_size)
        if sig != self._sig:
            self._data, self._sig = store.read_json(path, {}, quarantine=quarantine), sig
        return self._data

    def _read(self) -> dict[str, Any]:
        try:
            return self._load()
        except OSError:
            return {}

    def get(self, key: str, default: Any = None) -> Any:
        """File value, else DEFAULTS[key], else default. Re-reads the file when
        (mtime_ns, size) changed. A missing or unparsable file reads as {}."""
        with self._lock:
            data = self._read()
            return copy.deepcopy(data[key] if key in data else DEFAULTS.get(key, default))

    def all(self) -> dict[str, Any]:
        with self._lock:
            return copy.deepcopy(self._read())

    def set(self, key: str, value: Any) -> None:
        self.update({key: value})

    def update(self, changes: dict[str, Any]) -> None:
        """Read-modify-write under an RLock, atomic, indent=4, unknown keys kept.
        Calls every on_change listener with the frozenset of changed keys.
        Never writes when nothing changed."""
        with self._lock:
            self._sig = None      # re-read, and set a damaged file aside before replacing it
            data = dict(self._load(quarantine=True))
            changed = frozenset(k for k, v in changes.items() if data.get(k, _MISSING) != v)
            for key in changed:
                if changes[key] is _MISSING:
                    del data[key]
                else:
                    data[key] = copy.deepcopy(changes[key])
            if not changed:
                return
            store.atomic_write_json(self.path, data, indent=4)
            self._sig = None
            listeners = list(self._listeners)
        for fn in listeners:
            try:
                fn(changed)
            except Exception:
                from alfred import log
                if log.strict():
                    raise
                log.get(__name__).exception("config listener failed")

    def remove(self, key: str) -> None:
        self.update({key: _MISSING})

    def on_change(self, fn: Callable[[frozenset[str]], None]) -> None:
        self._listeners.append(fn)

    def api_key(self) -> str:
        """gemini_api_key, GEMINI_API_KEY, api_key from the file, then
        os.environ['GEMINI_API_KEY']. '' when none. Stripped."""
        data = self.all()
        for value in (*(data.get(k) for k in ("gemini_api_key", "GEMINI_API_KEY", "api_key")),
                      os.environ.get("GEMINI_API_KEY")):
            if isinstance(value, str) and value.strip():
                return value.strip()
        return ""

    def exists(self) -> bool:
        return self.path.is_file()

    def is_secret(self, key: str) -> bool:
        return any(word in key.lower() for word in SECRET_WORDS)

    def secret_values(self) -> list[str]:
        """Every non-empty string stored under a secret-named key (for redaction)."""
        found: list[str] = []

        def walk(node: dict[str, Any]) -> None:
            for key, value in node.items():
                if isinstance(value, dict):
                    walk(value)
                elif isinstance(value, str) and value and self.is_secret(str(key)):
                    found.append(value)
        walk(self.all())
        return found

    # typed conveniences (all go through get)
    @property
    def assistant_name(self) -> str:
        return str(self.get("assistant_name") or "Alfred").strip() or "Alfred"

    @property
    def user_name(self) -> str:
        return str(self.get("user_name") or "").strip()

    @property
    def voice_name(self) -> str:
        voice = self.get("voice_name")
        return voice if voice in VOICES else DEFAULTS["voice_name"]

    def flag(self, key: str) -> bool:
        return bool(self.get(key, False))

    def turn_tuning(self) -> dict[str, Any]:
        """Validated: silence_ms clamped 200..3000, prefix_ms 0..1000."""
        saved = self.get("turn_tuning")
        out = {**DEFAULTS["turn_tuning"], **(saved if isinstance(saved, dict) else {})}
        out["enabled"] = bool(out["enabled"])
        for key, low, high in (("silence_ms", 200, 3000), ("prefix_ms", 0, 1000)):
            try:
                out[key] = max(low, min(high, int(out[key])))
            except (TypeError, ValueError):
                out[key] = DEFAULTS["turn_tuning"][key]
        return out


_config: Config | None = None


def get_config() -> Config:
    """Process-wide instance, created on first call."""
    global _config
    if _config is None:
        _config = Config()
    return _config


def set_config(cfg: Config | None) -> None:
    """Tests and app boot."""
    global _config
    _config = cfg
