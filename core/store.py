"""Small personal JSON files in ~/.alfred (lists, habits, expenses), next to calendar.json."""
from __future__ import annotations

import copy
import json
import threading
from pathlib import Path

from core.undo import push_undo
from memory.config_manager import atomic_write

DIR = Path.home() / ".alfred"
_lock = threading.RLock()


def load(name: str, default):
    """The stored value, or a copy of `default` when there is none."""
    path = DIR / f"{name}.json"
    with _lock:
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
            if isinstance(data, type(default)):
                return data
        except FileNotFoundError:
            return copy.deepcopy(default)
        except (OSError, ValueError):
            pass
        # Unreadable: keep it aside, or the next save would wipe it.
        try:
            path.replace(path.with_suffix(".damaged.json"))
        except OSError:
            pass
        return copy.deepcopy(default)


def change(name: str, default, edit, undo_label: str):
    """Load, let `edit(data)` modify it, save, and make the step undoable. Returns edit's result."""
    with _lock:
        data = load(name, default)
        before = copy.deepcopy(data)
        result = edit(data)
        if data != before:
            _save(name, data)

            def restore() -> str:
                _save(name, before)
                return f"Undone: {undo_label}"

            push_undo(undo_label, restore)
        return result


def _save(name: str, data) -> None:
    with _lock:
        DIR.mkdir(parents=True, exist_ok=True)
        atomic_write(DIR / f"{name}.json", json.dumps(data, indent=2, ensure_ascii=False))
