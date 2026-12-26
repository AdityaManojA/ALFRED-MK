"""Atomic JSON I/O, the named stores in ~/.alfred, and the undo stack."""
from __future__ import annotations

import copy
import json
import os
import threading
import time
from pathlib import Path
from typing import Any, Callable, TypeVar

from alfred import paths

T = TypeVar("T")

MAX_UNDO = 10

_lock = threading.RLock()
_undo: list[tuple[str, Callable[[], str]]] = []


def atomic_write_text(path: Path, text: str) -> None:
    """mkdir parents; write '<name>.tmp-<pid>' beside it; flush+fsync; os.replace.
    PermissionError is retried 5 times, 50 ms apart. Leaves no temp file behind."""
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(f"{path.name}.tmp-{os.getpid()}")
    try:
        with open(tmp, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)
            f.flush()
            os.fsync(f.fileno())
        for attempt in range(6):
            try:
                os.replace(tmp, path)
                return
            except PermissionError:      # Windows: a reader has the target open
                if attempt == 5:
                    raise
                time.sleep(0.05)
    finally:
        tmp.unlink(missing_ok=True)


def atomic_write_json(path: Path, obj: Any, *, indent: int = 2) -> None:
    """ensure_ascii=False, trailing newline."""
    atomic_write_text(path, json.dumps(obj, indent=indent, ensure_ascii=False) + "\n")


class Backend:
    """Storage seam. DiskBackend is the default; tests install FakeStore."""
    def read(self, path: Path) -> Any:      # raises FileNotFoundError / ValueError
        raise NotImplementedError

    def write(self, path: Path, obj: Any, indent: int) -> None:
        raise NotImplementedError


class DiskBackend(Backend):
    def __init__(self, encoding: str = "utf-8") -> None:
        self.encoding = encoding

    def read(self, path: Path) -> Any:
        return json.loads(Path(path).read_text(encoding=self.encoding))

    def write(self, path: Path, obj: Any, indent: int) -> None:
        atomic_write_json(path, obj, indent=indent)


_backend: Backend = DiskBackend()


def use(backend: Backend | None) -> None:
    """Swap the backend for load/change/load_file/change_file. None restores disk."""
    global _backend
    _backend = backend or DiskBackend()


def _read(backend: Backend, path: Path, default: T, quarantine: bool) -> T:
    """A locked file (any other OSError) raises: reading it as empty would let the
    next save wipe it."""
    path = Path(path)
    try:
        data = backend.read(path)
        if isinstance(data, type(default)):
            return data
    except FileNotFoundError:
        return copy.deepcopy(default)
    except ValueError:
        pass
    if quarantine:
        try:
            path.replace(path.with_name(f"{path.stem}.damaged-{time.time_ns()}{path.suffix}"))
        except OSError:
            pass
    return copy.deepcopy(default)


def read_json(path: Path, default: T, *, quarantine: bool = False,
              encoding: str = "utf-8") -> T:
    """Parsed value, or a deep copy of default when the file is missing, unparsable
    or not the same top-level type as default. With quarantine=True a damaged file
    is renamed '<stem>.damaged-<time_ns><suffix>' first."""
    return _read(DiskBackend(encoding), path, default, quarantine)


def load(name: str, default: T) -> T:
    """Named store ~/.alfred/<name>.json. Always a deep copy. Quarantines damage."""
    return load_file(paths.store_file(name), default)


def change(name: str, default: T, edit: Callable[[T], Any], label: str = "") -> Any:
    """Under one RLock: load, deep-copy, edit(data) mutates in place, save only if
    changed, push an undo entry restoring the previous snapshot when label is set.
    Returns what edit returned. label is cut to 120 chars."""
    return change_file(paths.store_file(name), default, edit, label)


def load_file(path: Path, default: T) -> T:
    with _lock:
        return copy.deepcopy(_read(_backend, path, default, True))


def change_file(path: Path, default: T, edit: Callable[[T], Any], label: str = "",
                *, indent: int = 2) -> Any:
    """Same semantics for a file outside ~/.alfred (schedule, watchlist, notes)."""
    path, label = Path(path), label[:120]
    with _lock:
        data = load_file(path, default)
        before = copy.deepcopy(data)
        result = edit(data)
        if data != before:
            _backend.write(path, data, indent)
            if label:
                def restore() -> str:
                    with _lock:
                        _backend.write(path, before, indent)
                    return f"Undone: {label}"
                push_undo(label, restore)
        return result


def push_undo(label: str, fn: Callable[[], str]) -> None:
    """fn() undoes one action and returns a sentence. Stack depth MAX_UNDO, LIFO."""
    with _lock:
        _undo.append((label[:120], fn))
        del _undo[:-MAX_UNDO]


def undo() -> str:
    """Runs the newest entry. 'Nothing to undo.' when empty. Never raises."""
    with _lock:
        if not _undo:
            return "Nothing to undo."
        label, fn = _undo.pop()
    try:
        return str(fn() or f"Undone: {label}")
    except Exception:
        from alfred import log
        log.get(__name__).exception("undo failed: %s", label)
        return f"I could not undo {label}."


def undo_labels() -> list[str]:
    with _lock:
        return [label for label, _ in _undo]


def clear_undo() -> None:
    with _lock:
        _undo.clear()
