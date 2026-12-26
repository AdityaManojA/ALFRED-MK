"""In-memory TTL cache, thread-safe."""
from __future__ import annotations

import threading
import time

_lock = threading.Lock()
_items: dict[str, tuple[float, object]] = {}


def key(namespace: str, **parts: object) -> str:
    return f"{namespace}:" + "|".join(f"{k}={parts[k]}" for k in sorted(parts))


def get(k: str) -> object | None:
    with _lock:
        hit = _items.get(k)
        if hit is None:
            return None
        if hit[0] <= time.monotonic():
            del _items[k]
            return None
        return hit[1]


def put(k: str, value: object, ttl_s: float) -> None:
    with _lock:
        _items[k] = (time.monotonic() + ttl_s, value)


def invalidate(prefix: str) -> int:
    with _lock:
        gone = [k for k in _items if k.startswith(prefix)]
        for k in gone:
            del _items[k]
        return len(gone)


def clear() -> None:
    with _lock:
        _items.clear()
