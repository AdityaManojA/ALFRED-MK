"""Every path the app uses, as a function. The only module that looks at __file__."""
from __future__ import annotations

import json
import os
from pathlib import Path

_roots: dict[str, Path | None] = {"code": None, "data": None, "home": None}
_found: list[Path] = []          # discovered data root, cached


def set_roots(*, code: Path | None = None, data: Path | None = None,
              home: Path | None = None) -> None:
    """Override roots (tests, settings). Passing None leaves a root unchanged."""
    for name, value in (("code", code), ("data", data), ("home", home)):
        if value is not None:
            _roots[name] = Path(value)
    _found.clear()


def reset_roots() -> None:
    _roots.update(code=None, data=None, home=None)
    _found.clear()


def code_root() -> Path:
    """The checkout: assets/, Icons/, models/, config/*.png, config/protocols.yaml."""
    return _roots["code"] or Path(__file__).resolve().parent.parent


def data_root() -> Path:
    """Where the user's config/, memory/ and data/ live. Discovered once, cached."""
    if _roots["data"]:
        return _roots["data"]
    if not _found:
        _found.append(discover_data_root())
    return _found[0]


def home_root() -> Path:
    """~/.alfred (created on first write, not on call)."""
    return _roots["home"] or Path.home() / ".alfred"


def discover_data_root() -> Path:
    """First match: $ALFRED_ROOT; ~/.alfred/root.json {"root": ...} if that dir exists;
    code_root() if it has config/api_keys.json; a sibling 'Alfred-Mark-*' dir with
    config/api_keys.json (prefer one that also has memory/long_term.json, then the
    newest api_keys.json); else code_root(). Never the cwd. Reads no file contents."""
    env = os.environ.get("ALFRED_ROOT", "").strip()
    if env:
        return Path(env).expanduser()
    try:
        saved = json.loads((home_root() / "root.json").read_text(encoding="utf-8"))["root"]
        if saved and Path(saved).is_dir():
            return Path(saved)
    except (OSError, ValueError, KeyError, TypeError):
        pass
    code = code_root()
    keys = Path("config", "api_keys.json")
    if (code / keys).is_file():
        return code
    try:
        siblings = [d for d in code.parent.glob("Alfred-Mark-*")
                    if d != code and (d / keys).is_file()]
        if siblings:
            return max(siblings, key=lambda d: ((d / "memory" / "long_term.json").is_file(),
                                                (d / keys).stat().st_mtime_ns))
    except OSError:
        pass
    return code


def remember_data_root(path: Path) -> None:
    """Write ~/.alfred/root.json atomically and switch data_root() to it."""
    from alfred import store
    store.atomic_write_json(home_root() / "root.json", {"root": str(path)})
    _roots["data"] = Path(path)


# ---- user files under data_root() ------------------------------------------
def config_file() -> Path:
    return data_root() / "config" / "api_keys.json"

def memory_file() -> Path:
    return data_root() / "memory" / "long_term.json"

def clipboard_file() -> Path:
    return data_root() / "memory" / "clipboard_history.json"

def playlist_file() -> Path:
    return data_root() / "config" / "music_playlist.json"

def intel_notes_file() -> Path:
    return data_root() / "config" / "intel_notes.json"

def protocols_files() -> list[Path]:
    """Existing files, lowest priority first: code_root()/config/protocols.yaml,
    data_root()/config/protocols.yaml, data_root()/config/users/<safe user>/protocols.yaml."""
    from alfred.config import get_config
    user = "".join(c for c in get_config().user_name if c.isalnum() or c in " -_").rstrip()
    user = user.replace(" ", "_") or "default_user"      # legacy directory naming
    conf = data_root() / "config"
    wanted = [code_root() / "config" / "protocols.yaml", conf / "protocols.yaml",
              conf / "users" / user / "protocols.yaml"]
    return [p for p in dict.fromkeys(wanted) if p.is_file()]

def data_file(name: str) -> Path:
    return data_root() / "data" / name

# ---- files under home_root() -----------------------------------------------
def store_file(name: str) -> Path:
    return home_root() / f"{name}.json"

def log_dir() -> Path:
    return home_root() / "logs"

def crash_log() -> Path:
    return home_root() / "crashes.log"

def voice_profiles_dir() -> Path:
    return home_root() / "voice_profiles"

def secrets_file() -> Path:
    return home_root() / "secrets.env"

def cache_dir() -> Path:
    return home_root() / "cache"

# ---- shipped assets under code_root() --------------------------------------
def asset(*parts: str) -> Path:
    return code_root().joinpath("assets", *parts)

def icon(name: str) -> Path:
    return code_root() / "Icons" / name

def model(name: str) -> Path:
    path = code_root() / "models" / name
    if name == "alfred.onnx" and not path.is_file():
        return code_root() / "alfred.onnx"
    return path

def font_file() -> Path:
    return asset("fonts", "PlusJakartaSans[wght].ttf")

def emblem_file() -> Path:
    logo = code_root() / "config" / "batman_logo.png"
    return logo if logo.is_file() else code_root() / "config" / "alfred_bg.png"
