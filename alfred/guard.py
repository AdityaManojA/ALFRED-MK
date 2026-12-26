"""Path policy, used by file-touching tools only."""
from __future__ import annotations

import os
import sys
from pathlib import Path

from alfred import AlfredError, paths

_SHORTCUTS = {"desktop": "Desktop", "downloads": "Downloads", "documents": "Documents",
              "pictures": "Pictures", "music": "Music", "home": "",
              "videos": "Movies" if sys.platform == "darwin" else "Videos"}


def _real(path: Path) -> Path:
    return Path(os.path.realpath(path))


def _inside(path: Path, root: Path) -> bool:
    return path == _real(root) or _real(root) in path.parents


def resolve(path: str, *, base: Path | None = None) -> Path:
    """Expands ~ and the shortcuts desktop, downloads, documents, pictures, music,
    videos, home (also 'desktop/sub/file'). Relative paths resolve against base or
    ~/Desktop. Never against the cwd."""
    home = Path.home()
    text = str(path).strip().strip("\"'")
    first, _, rest = text.replace("\\", "/").partition("/")
    if first.lower() in _SHORTCUTS:
        return _real(home / _SHORTCUTS[first.lower()] / rest)
    found = Path(os.path.expanduser(text))
    return _real(found if found.is_absolute() else (base or home / "Desktop") / found)


def check_read(path: str | Path) -> Path:
    """Resolved path. AlfredError('I am not allowed to open that.') for anything
    inside ~/.ssh, ~/.gnupg, keychains, ~/.alfred/secrets.env, or any file named
    api_keys.json (sibling checkouts hold real keys)."""
    found, home = resolve(str(path)), Path.home()
    secret_dirs = (home / ".ssh", home / ".gnupg", home / "Library" / "Keychains",
                   Path("/Library/Keychains"), paths.secrets_file(), paths.config_file())
    if any(_inside(found, d) for d in secret_dirs) or found.name == "api_keys.json":
        raise AlfredError("I am not allowed to open that.")
    return found


def check_write(path: str | Path) -> Path:
    """As check_read, and the path must be inside the user's home (or a mounted
    volume under /Volumes) and outside ~/Library, the data root's config/ and
    memory/, and the code root. AlfredError('I am not allowed to write there.')."""
    found, home = check_read(path), Path.home()
    on_volume = len(found.parts) > 3 and found.parts[1] == "Volumes"
    closed = (home / "Library", paths.data_root() / "config", paths.data_root() / "memory",
              paths.code_root())
    if not (_inside(found, home) or on_volume) or any(_inside(found, d) for d in closed):
        raise AlfredError("I am not allowed to write there.")
    return found


def is_protected_root(path: Path) -> bool:
    """Home, Desktop, Documents, Downloads, /, a volume root: never deletable."""
    found, home = _real(Path(path)), _real(Path.home())
    return (found in (home, home / "Desktop", home / "Documents", home / "Downloads")
            or found == Path(found.anchor) or found.parent == Path("/Volumes"))
