"""Persistent application configuration backed by ``config/api_keys.json``.

A single JSON document holds every user-facing setting (API credentials, the
assistant/user names, the chosen voice, device selections, per-plugin config and
so on). This module is the only reader and writer of that file. It keeps an
in-memory copy so repeated getters do not re-read the disk, and reloads only
when the file changes underneath it (detected from its size and mtime). Every
write is a read-modify-write under a process lock, so two threads saving
different fields never clobber each other.
"""
from __future__ import annotations

import copy
import json
import os
import sys
import threading
import zlib
from pathlib import Path


def get_base_dir() -> Path:
    """Return the app root: the executable's folder when frozen, else the repo root."""
    if getattr(sys, "frozen", False):
        return Path(sys.executable).resolve().parent
    return Path(__file__).resolve().parent.parent


BASE_DIR = get_base_dir()
CONFIG_DIR = BASE_DIR / "config"
CONFIG_FILE = CONFIG_DIR / "api_keys.json"

# --- in-memory cache -------------------------------------------------------
_LOCK = threading.RLock()
_CACHE: dict | None = None
_CACHE_SIG: tuple[int, int] | None = None


def _signature_unlocked() -> tuple[int, int] | None:
    """Return (mtime_ns, size) of api_keys.json, or None if it cannot be stat'ed."""
    try:
        st = CONFIG_FILE.stat()
    except OSError:
        return None
    return (st.st_mtime_ns, st.st_size)


def _plugin_settings_state(data: dict) -> tuple:
    """Return the (plugins_enabled, plugin_config) pair used to detect plugin changes."""
    enabled = json.dumps(data.get("plugins_enabled", {}), sort_keys=True)
    cfg = json.dumps(data.get("plugin_config", {}), sort_keys=True)
    return (enabled, cfg)


def _read_config_unlocked() -> dict:
    """Return the cached config, reloading api_keys.json when its signature changed."""
    global _CACHE, _CACHE_SIG
    sig = _signature_unlocked()
    if _CACHE is not None and sig == _CACHE_SIG:
        return _CACHE
    if sig is None:
        _CACHE = {}
        _CACHE_SIG = None
        return _CACHE
    try:
        loaded = json.loads(CONFIG_FILE.read_text(encoding="utf-8"))
        if not isinstance(loaded, dict):
            loaded = {}
    except (OSError, ValueError):
        loaded = {}
    _CACHE = loaded
    _CACHE_SIG = sig
    return _CACHE


def _write_config_unlocked(data: dict, previous: dict, *, indent: int = 2) -> None:
    """Write config to api_keys.json and refresh the cache and its signature.

    On failure the cache keeps the previous value, so a half-finished write never
    advances what getters return.
    """
    global _CACHE, _CACHE_SIG
    CONFIG_DIR.mkdir(parents=True, exist_ok=True)
    CONFIG_FILE.write_text(json.dumps(data, indent=indent, ensure_ascii=False), encoding="utf-8")
    _CACHE = data
    _CACHE_SIG = _signature_unlocked()


def _update_config(mutator, *, indent: int = 2) -> dict:
    """Apply a mutator to a copy of the config under the lock and write it back."""
    with _LOCK:
        previous = _read_config_unlocked()
        draft = copy.deepcopy(previous)
        mutator(draft)
        _write_config_unlocked(draft, previous, indent=indent)
        return copy.deepcopy(draft)


def invalidate_config_cache() -> None:
    """Discard cached config after an out-of-band change to api_keys.json."""
    global _CACHE, _CACHE_SIG
    with _LOCK:
        _CACHE = None
        _CACHE_SIG = None


def get_plugin_settings_revision() -> int:
    """Return the generation used by plugin settings schema caches.

    Derived from the current plugin state on disk, so it changes whenever plugin
    config or enablement changes — including an out-of-band write to the file.
    """
    with _LOCK:
        data = _read_config_unlocked()
        enabled, cfg = _plugin_settings_state(data)
        return zlib.crc32(f"{enabled}|{cfg}".encode("utf-8"))


def ensure_config_dir() -> None:
    """Create the config directory if it does not exist."""
    CONFIG_DIR.mkdir(parents=True, exist_ok=True)


def config_exists() -> bool:
    """Return True if api_keys.json exists."""
    return CONFIG_FILE.is_file()


def load_api_keys() -> dict:
    """Return a deep copy of the current config dict."""
    with _LOCK:
        return copy.deepcopy(_read_config_unlocked())


def _get(key: str, default=None):
    with _LOCK:
        return copy.deepcopy(_read_config_unlocked().get(key, default))


def _save_flag(key: str, value) -> None:
    """Read-modify-write one key without disturbing the rest of the config."""
    _update_config(lambda d: d.__setitem__(key, value))


def _patch_config(**fields) -> None:
    """Read-modify-write one or more keys in api_keys.json."""
    _update_config(lambda d: d.update(fields))


# --- credentials / provider -----------------------------------------------
def save_api_keys(gemini_api_key: str) -> None:
    """Persist the Gemini API key, also recording os_system if not already set."""
    def mutate(d: dict) -> None:
        d["gemini_api_key"] = gemini_api_key
        d.setdefault("os_system", sys.platform)
    _update_config(mutate)


def get_gemini_key():
    """Return the Gemini API key from config or the GEMINI_API_KEY env var, or None."""
    return _get("gemini_api_key") or os.environ.get("GEMINI_API_KEY") or os.environ.get("GOOGLE_API_KEY") or None


def get_llm_provider() -> str:
    """Return the configured LLM provider name in lowercase (default 'gemini')."""
    return str(_get("llm_provider", "gemini") or "gemini").lower()


def get_openrouter_key():
    """Return the OpenRouter API key from config or the environment, or None."""
    return _get("openrouter_api_key") or os.environ.get("OPENROUTER_API_KEY") or None


def get_openrouter_model() -> str:
    """Return the configured OpenRouter model, defaulting to Claude 3.5 Sonnet."""
    return _get("openrouter_model") or "anthropic/claude-3.5-sonnet"


def save_openrouter_config(api_key: str, model: str) -> None:
    """Switch the provider to OpenRouter and persist its API key and model."""
    _patch_config(llm_provider="openrouter", openrouter_api_key=api_key, openrouter_model=model)


def is_configured() -> bool:
    """Return True if the active LLM provider has usable credentials."""
    provider = get_llm_provider()
    if provider == "openrouter":
        return bool(get_openrouter_key())
    return bool(get_gemini_key())


# --- identity --------------------------------------------------------------
def get_assistant_name() -> str:
    """Return the configured assistant name, or 'Alfred' if not set."""
    return _get("assistant_name") or "Alfred"


def get_user_name() -> str:
    """Return the configured user name for addressing."""
    return _get("user_name") or ""


def save_assistant_config(assistant_name: str, user_name: str) -> None:
    """Persist assistant name and user name to config."""
    _patch_config(assistant_name=assistant_name, user_name=user_name)


# --- voice -----------------------------------------------------------------
AVAILABLE_VOICES = ("Charon", "Puck", "Kore", "Fenrir", "Aoede")
DEFAULT_VOICE = "Charon"


def get_voice() -> str:
    """Return the configured Live voice, falling back to the default if unset or unknown."""
    name = _get("voice_name") or DEFAULT_VOICE
    return name if name in AVAILABLE_VOICES else DEFAULT_VOICE


def save_voice(voice_name: str) -> None:
    """Persist the chosen Live voice. Unknown names collapse to the default."""
    name = voice_name if voice_name in AVAILABLE_VOICES else DEFAULT_VOICE
    _save_flag("voice_name", name)


VOICE_ENGINES = ("default", "jarvis")
DEFAULT_VOICE_ENGINE = "default"


def get_voice_engine() -> str:
    """Return the selected voice engine ('default' or 'jarvis')."""
    engine = _get("voice_engine")
    if engine not in VOICE_ENGINES:
        nested = _get("voice", {}) or {}
        engine = nested.get("engine") if isinstance(nested, dict) else None
    return engine if engine in VOICE_ENGINES else DEFAULT_VOICE_ENGINE


def save_voice_engine(engine: str) -> None:
    """Persist the selected voice engine ('default' or 'jarvis'), coercing unknowns."""
    chosen = engine if engine in VOICE_ENGINES else DEFAULT_VOICE_ENGINE

    def mutate(d: dict) -> None:
        d["voice_engine"] = chosen
        nested = d.get("voice")
        if not isinstance(nested, dict):
            nested = {}
        nested["engine"] = chosen
        d["voice"] = nested
    _update_config(mutate)


def get_jarvis_allow_cpu() -> bool:
    """Whether Jarvis inference is permitted on CPU when CUDA is absent."""
    return bool(_get("jarvis_allow_cpu", False))


def save_jarvis_allow_cpu(enabled: bool) -> None:
    """Persist CPU inference toggle for Jarvis voice."""
    _save_flag("jarvis_allow_cpu", bool(enabled))


# --- input / gating toggles -----------------------------------------------
def get_wake_word_enabled() -> bool:
    """Whether local wake-word gating is on (assistant sleeps until the wake phrase)."""
    return bool(_get("wake_word_enabled", False))


def save_wake_word_enabled(enabled: bool) -> None:
    """Persist whether local wake-word gating is enabled."""
    _save_flag("wake_word_enabled", bool(enabled))


def get_push_to_talk_enabled() -> bool:
    """Hold-a-key-to-speak. When on, the mic is closed unless the chord is held."""
    return bool(_get("push_to_talk_enabled", False))


def save_push_to_talk_enabled(enabled: bool) -> None:
    """Persist whether push-to-talk is enabled."""
    _save_flag("push_to_talk_enabled", bool(enabled))


def get_clipboard_monitor_enabled() -> bool:
    """Whether real-time clipboard copy stream interception and monitoring is enabled."""
    return bool(_get("clipboard_monitor_enabled", False))


def save_clipboard_monitor_enabled(enabled: bool) -> None:
    """Persist user preference for clipboard stream interception."""
    _save_flag("clipboard_monitor_enabled", bool(enabled))


# --- HUD / model behaviour -------------------------------------------------
HUD_STYLES = ("reactive",)


def get_hud_style() -> str:
    """The speech-reactive globe is the only supported HUD."""
    return "reactive"


def save_hud_style(style: str) -> None:
    """Preserve the compatibility API while coercing every value to Reactive."""
    _save_flag("hud_style", "reactive")


def get_thinking_enabled() -> bool:
    """Whether the Live model may spend tokens thinking before it answers."""
    return bool(_get("thinking_enabled", False))


def save_thinking_enabled(enabled: bool) -> None:
    """Persist whether the Live model may use thinking tokens."""
    _save_flag("thinking_enabled", bool(enabled))


def get_turn_tuning() -> dict:
    """How eagerly the server decides you have stopped speaking."""
    value = _get("turn_tuning")
    return dict(value) if isinstance(value, dict) else {}


def save_turn_tuning(values: dict) -> None:
    """Merge the given values into the stored turn_tuning settings."""
    def mutate(d: dict) -> None:
        current = d.get("turn_tuning")
        current = dict(current) if isinstance(current, dict) else {}
        current.update(values or {})
        d["turn_tuning"] = current
    _update_config(mutate)


def get_proactive_audio_enabled() -> bool:
    """Whether the model may decide an utterance was not aimed at it and stay silent."""
    return bool(_get("proactive_audio_enabled", False))


def save_proactive_audio_enabled(enabled: bool) -> None:
    """Persist whether proactive audio is enabled."""
    _save_flag("proactive_audio_enabled", bool(enabled))


MEDIA_RESOLUTIONS = ("low", "medium", "high")


def get_media_resolution() -> str:
    """How finely the model tokenises the screenshots and camera frames it is given."""
    value = _get("media_resolution", "medium")
    return value if value in MEDIA_RESOLUTIONS else "medium"


def save_media_resolution(value: str) -> None:
    """Persist the media resolution, coercing unknown values to 'medium'."""
    _save_flag("media_resolution", value if value in MEDIA_RESOLUTIONS else "medium")


def get_brief_enabled() -> bool:
    """Return whether the morning brief is enabled (default True)."""
    return bool(_get("morning_brief_enabled", True))


def save_brief_enabled(enabled: bool) -> None:
    """Persist whether the morning brief is enabled."""
    _save_flag("morning_brief_enabled", bool(enabled))


# --- audio devices ---------------------------------------------------------
def get_input_device() -> str:
    """Microphone device name, or '' for the system default."""
    return _get("input_device") or ""


def save_input_device(name: str) -> None:
    """Persist the microphone device name ('' means system default)."""
    _save_flag("input_device", name or "")


def get_output_device() -> str:
    """Speaker device name, or '' for the system default."""
    return _get("output_device") or ""


def save_output_device(name: str) -> None:
    """Persist the speaker device name ('' means system default)."""
    _save_flag("output_device", name or "")


# --- app icon / media destination -----------------------------------------
def get_app_icon() -> str:
    """Return the configured app icon filename or path, or '' if default."""
    return _get("app_icon") or ""


def save_app_icon(icon_name_or_path: str) -> None:
    """Save the chosen app icon setting to config."""
    _save_flag("app_icon", icon_name_or_path or "")


def get_video_play_destination():
    """Return remembered video play destination ('app', 'youtube', 'default', ...) or None."""
    return _get("video_play_destination") or None


def save_video_play_destination(dest) -> None:
    """Save or clear remembered video play destination."""
    _save_flag("video_play_destination", dest or "")


# --- plugins ---------------------------------------------------------------
def get_plugin_enabled(plugin_name: str) -> bool:
    """All installed and compatible plugins are automatically enabled (opt-out retired)."""
    return True


def save_plugin_enabled(plugin_name: str, enabled: bool) -> None:
    """Legacy helper maintained for backward compatibility; eligible plugins stay active."""
    return None


def migrate_legacy_plugin_settings() -> None:
    """Safely retire legacy disabled-plugin flags without deleting unrelated user config."""
    def mutate(d: dict) -> None:
        d.pop("plugins_enabled", None)
    with _LOCK:
        if "plugins_enabled" in _read_config_unlocked():
            _update_config(mutate)


def get_plugin_config(namespace: str) -> dict:
    """All stored values for a namespace (empty dict if none set yet)."""
    store = _get("plugin_config", {}) or {}
    value = store.get(namespace, {}) if isinstance(store, dict) else {}
    return dict(value) if isinstance(value, dict) else {}


def get_plugin_setting(namespace: str, key: str, default=None):
    """A single value from a namespace, or `default` if unset."""
    return get_plugin_config(namespace).get(key, default)


def save_plugin_config(namespace: str, values: dict) -> None:
    """Merge `values` into a namespace's stored config (read-modify-write)."""
    def mutate(d: dict) -> None:
        store = d.get("plugin_config")
        store = dict(store) if isinstance(store, dict) else {}
        current = store.get(namespace)
        current = dict(current) if isinstance(current, dict) else {}
        current.update(values or {})
        store[namespace] = current
        d["plugin_config"] = store
    _update_config(mutate)


def get_media_settings() -> dict:
    """Privacy-safe Media Command settings stored with existing config data."""
    return get_plugin_config("media_command")


def save_media_settings(values: dict) -> None:
    """Persist the allowed Media Command settings under the media_command namespace."""
    save_plugin_config("media_command", values)
