"""The Qt entry point: qt_post (the only way onto the main thread) and run_ui."""
from __future__ import annotations

import sys
import threading
from collections import deque
from typing import Any, Callable

from PyQt6.QtCore import QObject, Qt, pyqtSignal
from PyQt6.QtGui import QFontDatabase
from PyQt6.QtWidgets import QApplication, QSystemTrayIcon

from alfred import log, paths
from alfred.bus import QuitRequested, ShuttingDown
from alfred.ui import theme

_log = log.get("ui.app")
_pending: deque[Callable[[], None]] = deque()
_lock = threading.Lock()
_poster: "_Poster | None" = None


class _Poster(QObject):
    """One queued signal: emitted from any thread, drained on the Qt main thread."""
    fire = pyqtSignal()

    def __init__(self) -> None:
        super().__init__()
        self.fire.connect(self.drain, Qt.ConnectionType.QueuedConnection)

    def drain(self) -> None:
        while _pending:
            try:
                thunk = _pending.popleft()
            except IndexError:
                return
            try:        # an exception escaping a Qt slot aborts the process
                thunk()
            except Exception:
                _log.exception("posted call failed")


def _ensure_poster() -> "_Poster | None":
    global _poster
    app = QApplication.instance()
    if app is None:
        return None
    with _lock:
        if _poster is None:
            poster = _Poster()
            poster.moveToThread(app.thread())   # first post may come from a worker thread
            _poster = poster
    return _poster


def qt_post(thunk: Callable[[], None]) -> None:
    """Run thunk on the Qt main thread. Safe from any thread, before or after the
    QApplication exists (queued until it does)."""
    global _poster
    _pending.append(thunk)
    for _attempt in range(2):
        poster = _poster or _ensure_poster()
        if poster is None:
            return
        try:
            poster.fire.emit()
            return
        except RuntimeError:        # Qt deleted it along with an earlier QApplication
            _poster = None


def _load_font(app: QApplication) -> None:
    fid = QFontDatabase.addApplicationFont(str(paths.font_file()))
    families = QFontDatabase.applicationFontFamilies(fid) if fid >= 0 else []
    if families:
        theme.FAMILY = families[0]
    else:
        _log.warning("bundled font missing; using the system font")
    app.setFont(theme.font(theme.BODY))


def run_ui(bus: Any, config: Any, meter: Any, platform: Any) -> int:
    """Creates QApplication (if none), loads the font, builds MainWindow, Tray and
    Hotkeys, shows the window, runs the event loop, returns the exit code. Must be
    called on the main thread. Publishes QuitRequested when the user quits."""
    app = QApplication.instance() or QApplication(sys.argv[:1])
    app.setApplicationName("ALFRED")
    app.setStyle("Fusion")
    app.setQuitOnLastWindowClosed(False)     # closing the window hides it or asks to quit
    _load_font(app)
    from alfred.ui.window import MainWindow
    window = MainWindow(bus, config, meter, platform)
    extras: list[Any] = []                   # keeps Tray and Hotkeys alive for the loop
    try:
        from alfred.ui.tray import Tray
        extras.append(Tray(bus, config, window, window.settings_sheet))
        window.hide_on_close = QSystemTrayIcon.isSystemTrayAvailable()
    except Exception:
        _log.exception("tray unavailable")
    try:
        from alfred.ui.hotkey import Hotkeys
        extras.append(Hotkeys(bus, config, platform, window))
    except Exception:
        _log.exception("hotkeys unavailable")
    down: list[bool] = []

    def on_down(_event: Any) -> None:
        down.append(True)
        app.quit()
    unsubscribe = bus.subscribe(ShuttingDown, on_down, post=qt_post)
    window.show()
    qt_post(lambda: None)                    # drains whatever was posted before the app existed
    code = app.exec()
    unsubscribe()
    if not down:                             # the loop ended without the backend asking
        bus.publish(QuitRequested())
    return int(code)
