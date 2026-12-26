"""Lower other media players while Alfred speaks, with a saved state that survives a crash."""
from __future__ import annotations

import threading
from typing import Any

from alfred import log, paths, store

DUCK_PERCENT = 30        # players drop to this share of their own volume


class MediaDucker:
    """Implements api.Ducker. Calls may block on the OS: keep them off the event loop."""

    def __init__(self, platform: Any = None) -> None:
        self._platform = platform
        self._lock = threading.Lock()
        self._ducked = False

    def _os(self) -> Any:
        if self._platform is None:
            from alfred.platform import get_platform
            self._platform = get_platform()
        return self._platform

    def _saved(self) -> dict[str, int]:
        raw = store.read_json(paths.data_file("duck_state.json"), {})
        saved: dict[str, int] = {}
        for app, vol in (raw.items() if isinstance(raw, dict) else ()):
            try:                         # a damaged file must not block ducking for good
                if isinstance(vol, (int, float)):
                    saved[str(app)] = max(0, min(100, int(vol)))
            except (ValueError, OverflowError):
                pass
        return saved

    def duck(self) -> None:
        with self._lock:
            if self._ducked:
                return
            try:
                volumes = dict(self._os().media_volumes() or {})
                if not volumes:
                    return               # no player running: touch nothing
                # A leftover file holds the true originals; the live values are ducked ones.
                saved = {**volumes, **self._saved()}
                store.atomic_write_json(paths.data_file("duck_state.json"), saved)
                self._ducked = True
                for app, volume in volumes.items():
                    target = saved[app] * DUCK_PERCENT // 100
                    if target < volume:
                        self._set(app, target)
            except Exception as exc:
                log.get(__name__).warning("Could not lower media volume: %s", exc)

    def restore(self) -> None:
        with self._lock:
            self._ducked = False
            path = paths.data_file("duck_state.json")
            try:
                if not path.exists():
                    return
                saved = self._saved()
                # Only players still running: setting a closed one would launch it.
                running = dict(self._os().media_volumes() or {}) if saved else {}
                for app, volume in saved.items():
                    if app in running:
                        self._set(app, volume)
                path.unlink(missing_ok=True)
            except Exception as exc:
                log.get(__name__).warning("Could not restore media volume: %s", exc)

    def _set(self, app: str, percent: int) -> None:
        try:
            self._os().set_media_volume(app, percent)
        except Exception as exc:
            log.get(__name__).warning("Could not set the volume of %s: %s", app, exc)
