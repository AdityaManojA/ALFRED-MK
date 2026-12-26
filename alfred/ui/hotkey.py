"""The global hotkey and the in-window push-to-talk chord."""
from __future__ import annotations

import sys
import time
from typing import Any, Callable

from PyQt6.QtCore import QObject, QTimer
from PyQt6.QtGui import QKeySequence, QShortcut

from alfred import AlfredError, log
from alfred.bus import ConfigChanged, PttHeld, ShuttingDown, Toast, ToggleAwake
from alfred.ui.app import qt_post

_log = log.get("ui.hotkey")
LATCH_S = 0.42      # a shortcut has no key-up: the mic stays open this long after the last repeat
# Qt's "Ctrl" is the Command key on macOS, and Cmd+Space belongs to Spotlight.
CHORD = "Meta+Space" if sys.platform == "darwin" else "Ctrl+Space"
_KEYS = frozenset({"global_hotkey", "push_to_talk_enabled"})


class Hotkeys(QObject):
    """Global hotkey (config global_hotkey): with push_to_talk_enabled it holds the mic open
    while down, otherwise a press toggles awake. In the window, Ctrl+Space is push-to-talk."""

    def __init__(self, bus: Any, config: Any, platform: Any, window: Any,
                 clock: Callable[[], float] = time.monotonic) -> None:
        super().__init__(window)
        self._bus, self._config, self._platform, self._clock = bus, config, platform, clock
        self._unregister: Callable[[], None] | None = None
        self._ptt = False
        self._global_down = False
        self._held_until: float | None = None       # in-window chord: None = not held
        self._timer = QTimer(self)                  # runs only while the chord is latched
        self._timer.setSingleShot(True)
        self._timer.timeout.connect(self.check_latch)
        self._chord = QShortcut(QKeySequence(CHORD), window)
        self._chord.setAutoRepeat(True)
        self._chord.activated.connect(self.chord_pressed)
        self._unsubs = [bus.subscribe(ConfigChanged, self._on_config, post=qt_post),
                        bus.subscribe(ShuttingDown, lambda e: self.close(), post=qt_post)]
        self._apply()

    def _apply(self) -> None:
        """(Re)register from the config. Anything held is released first."""
        self._release()
        self._ptt = self._config.flag("push_to_talk_enabled")
        self._chord.setEnabled(self._ptt)
        combo = str(self._config.get("global_hotkey", "") or "").strip()
        try:
            self._unregister = self._platform.register_hotkey(combo, self._on_global)
        except AlfredError as e:        # the base platform has no global hotkeys
            _log.warning("global hotkey %r not registered: %s", combo, e)
            self._bus.publish(Toast(f"The global hotkey {combo} could not be set.", "warn"))

    def _release(self) -> None:
        if self._unregister is not None:
            unregister, self._unregister = self._unregister, None
            try:
                unregister()
            except Exception:
                _log.exception("could not unregister the global hotkey")
        self._timer.stop()
        if self._global_down or self._held_until is not None:
            self._global_down, self._held_until = False, None
            self._bus.publish(PttHeld(False))

    def _on_global(self, down: bool) -> None:
        """May run on an OS thread: only publishes."""
        if self._ptt:
            self._global_down = bool(down)
            self._bus.publish(PttHeld(bool(down)))
        elif down:
            self._bus.publish(ToggleAwake())

    def chord_pressed(self) -> None:
        """Each press or auto-repeat extends the latch; the first one opens the mic."""
        if not self._ptt:
            return
        first = self._held_until is None
        self._held_until = self._clock() + LATCH_S
        if first:
            self._bus.publish(PttHeld(True))
            self._timer.start(int(LATCH_S * 1000))

    def check_latch(self) -> None:
        """Timer: release once no repeat arrived for LATCH_S, else wait for the rest."""
        if self._held_until is None:
            return
        left = self._held_until - self._clock()
        if left > 0:
            self._timer.start(max(1, int(left * 1000)))
            return
        self._held_until = None
        self._bus.publish(PttHeld(False))

    def _on_config(self, e: ConfigChanged) -> None:
        if _KEYS & e.keys:
            self._apply()

    def close(self) -> None:
        for unsubscribe in self._unsubs:
            unsubscribe()
        self._unsubs = []
        self._release()
