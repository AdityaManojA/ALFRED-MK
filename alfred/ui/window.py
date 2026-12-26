"""The main window: header, orb, caption pair, input bar, footer, shortcuts.

It holds no backend reference. It reads Config, publishes and subscribes on the bus, and
knows its overlays only by class name."""
from __future__ import annotations

import importlib
import time
from pathlib import Path
from typing import Any

from PyQt6.QtCore import QEvent, QRectF, Qt, QTimer
from PyQt6.QtGui import QGuiApplication, QKeySequence, QPainter, QPen, QShortcut
from PyQt6.QtWidgets import (QFileDialog, QFrame, QHBoxLayout, QLabel, QLineEdit, QMainWindow,
                             QPushButton, QVBoxLayout, QWidget)

from alfred import log
from alfred.bus import (AudioStatus, ChatCleared, ConfigChanged, FileAttached, Interrupt,
                        LinkStatus, MicMuted, QuitRequested, RetryRequested, SetMuted,
                        ShuttingDown, StateChanged, Transcript, UserText)
from alfred.ui import frost, theme
from alfred.ui.app import qt_post

_log = log.get("ui.window")

STATUS_WORDS: dict[str, str] = {
    "offline": "Offline", "initialising": "Connecting", "idle": "Ready",
    "listening": "Listening", "thinking": "Thinking", "speaking": "Speaking",
    "sleeping": "Sleeping", "muted": "Muted",
}
_STATUS_COLOURS = {"Listening": "green", "Speaking": "pri", "Thinking": "pri",
                   "Muted": "muted_c"}
CAPTION_CHARS, YOU_CHARS = 220, 140
FOOTER_HINT = "F4 mute  \u00b7  F11 fullscreen  \u00b7  Esc stop"
# (module, class) in z-order, bottom first; Esc goes to the last one that wants it.
OVERLAYS: tuple[tuple[str, str], ...] = (
    ("alfred.ui.panels", "ToastStrip"), ("alfred.ui.panels", "StatusPills"),
    ("alfred.ui.panels", "ContentPanel"), ("alfred.ui.panels", "ImageView"),
    ("alfred.ui.media", "VideoView"), ("alfred.ui.panels", "ConfirmBanner"),
    ("alfred.ui.settings", "SettingsSheet"), ("alfred.ui.settings", "SetupPanel"),
)


def elide(text: str, limit: int) -> str:
    """One line of at most limit characters, ending in an ellipsis when cut."""
    text = " ".join(str(text).split())
    return text if len(text) <= limit else text[:limit - 1].rstrip() + "\u2026"


def _build(module: str, name: str, *args: Any) -> Any:
    """Import and construct one part; a broken part is logged and left out."""
    try:
        return getattr(importlib.import_module(module), name)(*args)
    except Exception:
        _log.exception("ui part unavailable: %s.%s", module, name)
        return None


class MicButton(QPushButton):
    """The mute toggle; draws a thin outline that follows the mic level while listening."""

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__("Mic on", parent)
        self._level = 0.0
        self._active = False

    def set_level(self, level: float, active: bool) -> None:
        level = max(0.0, min(1.0, float(level)))
        if active != self._active or abs(level - self._level) >= 0.025:
            self._level, self._active = level, bool(active)
            self.update()

    def paintEvent(self, event: Any) -> None:
        super().paintEvent(event)
        if not self._active or self._level <= 0.01:
            return
        p = QPainter(self)
        p.setRenderHint(QPainter.RenderHint.Antialiasing)
        p.setBrush(Qt.BrushStyle.NoBrush)
        p.setPen(QPen(theme.color("green", (45 + self._level * 145) / 255),
                      1.0 + self._level * 1.5))
        inset = 2.0 + (1.0 - self._level) * 1.5
        p.drawRoundedRect(QRectF(inset, inset, self.width() - inset * 2,
                                 self.height() - inset * 2), 10.0 - inset, 10.0 - inset)
        p.end()


class MainWindow(QMainWindow):
    def __init__(self, bus: Any, config: Any, meter: Any, platform: Any) -> None:
        super().__init__()
        frost.prepare(self)                  # before anything creates the native window
        self._bus, self._config, self._platform = bus, config, platform
        self._state = "initialising"
        self._muted = False
        self._quitting = False
        self.hide_on_close = False           # run_ui turns it on when a tray exists
        self.current_file = ""
        self._name = config.assistant_name or "Alfred"

        self.setWindowTitle(f"{self._name.upper()} \u2014 MARK-XI")
        self.setMinimumSize(920, 600)
        self.resize(1120, 720)
        screen = QGuiApplication.primaryScreen()
        if screen is not None:
            self.move(screen.availableGeometry().center() - self.rect().center())
        self.setAcceptDrops(True)
        self.setStyleSheet(theme.stylesheet() + frost.css(False))

        self._host = QWidget(self)
        self._host.setObjectName("alfredCentral")
        self._host.setAttribute(Qt.WidgetAttribute.WA_StyledBackground, True)
        self.setCentralWidget(self._host)
        self._orb = _build("alfred.ui.orb", "Orb", bus, config, meter, self._host)
        root = QVBoxLayout(self._host)
        root.setContentsMargins(0, 0, 0, 0)
        root.setSpacing(0)
        root.addWidget(self._header())
        root.addLayout(self._centre(), 1)
        root.addWidget(self._footer())

        self._overlays = [o for o in (_build(m, n, bus, config, self._host) for m, n in OVERLAYS)
                          if o is not None]
        self.settings_sheet = next(
            (o for o in self._overlays if type(o).__name__ == "SettingsSheet"), None)
        self._music = _build("alfred.ui.media", "MusicPlayer", bus, config, self)
        self._place_overlays()

        self._clock_timer = QTimer(self)     # single shot to the next minute, only while visible
        self._clock_timer.setSingleShot(True)
        self._clock_timer.timeout.connect(self._tick_clock)
        for key, slot in (("F4", self.toggle_mute), ("F11", self.toggle_fullscreen),
                          ("Esc", self.on_escape)):
            QShortcut(QKeySequence(key), self).activated.connect(slot)
        self._unsubs = [bus.subscribe(etype, handler, post=qt_post) for etype, handler in (
            (StateChanged, self._on_state), (LinkStatus, self._on_link),
            (Transcript, self._on_transcript), (MicMuted, lambda e: self._set_muted(e.muted)),
            (SetMuted, lambda e: self._set_muted(e.muted)),   # tray and hotkey mute too
            (AudioStatus, self._on_audio), (ChatCleared, self._on_cleared),
            (ConfigChanged, self._on_config), (ShuttingDown, self._on_shutdown))]
        self._refresh_status()

    def overlay_host(self) -> QWidget:
        return self._host

    # ---- construction ------------------------------------------------------
    def _label(self, text: str, size: float, colour: str, weight: int = 400) -> QLabel:
        label = QLabel(text)
        label.setFont(theme.font(size, weight))
        label.setStyleSheet(f"color: {theme.PALETTE[colour]};")
        return label

    def _header(self) -> QWidget:
        bar = QWidget()
        bar.setObjectName("alfredHeader")
        bar.setAttribute(Qt.WidgetAttribute.WA_StyledBackground, True)
        bar.setFixedHeight(44)
        lay = QHBoxLayout(bar)
        lay.setContentsMargins(8, 0, 12, 0)
        lay.setSpacing(8)
        self._settings_btn = QPushButton("Settings")
        self._settings_btn.setToolTip("Open settings")
        self._settings_btn.clicked.connect(self.open_settings)
        self._name_lbl = self._label(self._name, theme.BODY, "text", 600)
        self._status_lbl = self._label("Connecting", theme.BODY, "text_dim")
        self._link_lbl = self._label("", theme.SMALL, "text_med")
        self._retry_btn = QPushButton("Retry")
        self._retry_btn.clicked.connect(lambda: self._bus.publish(RetryRequested()))
        self._link_lbl.hide()
        self._retry_btn.hide()
        self._clock_lbl = self._label(time.strftime("%H:%M"), theme.BODY, "text_med")
        for w in (self._settings_btn, self._name_lbl, self._status_lbl):
            lay.addWidget(w)
        lay.addStretch(1)
        for w in (self._link_lbl, self._retry_btn, self._clock_lbl):
            lay.addWidget(w)
        return bar

    def _centre(self) -> QVBoxLayout:
        col = QVBoxLayout()
        col.setContentsMargins(24, 0, 24, 16)
        col.setSpacing(6)
        col.addWidget(self._orb if self._orb is not None else QWidget(), 1)
        centre = Qt.AlignmentFlag.AlignHCenter

        self._caption_lbl = self._label("Standing by.", theme.LARGE, "text")
        self._caption_lbl.setWordWrap(True)
        self._caption_lbl.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._caption_lbl.setFixedHeight(80)             # four lines
        self._caption_lbl.setFixedWidth(640)
        col.addWidget(self._caption_lbl, 0, centre)
        self._you_lbl = self._label("", theme.BODY, "text_dim")
        self._you_lbl.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._you_lbl.setFixedHeight(18)
        col.addWidget(self._you_lbl)

        bar = QFrame()
        bar.setObjectName("alfredInput")
        bar.setFixedHeight(42)
        bar.setFixedWidth(600)
        lay = QHBoxLayout(bar)
        lay.setContentsMargins(6, 0, 6, 0)
        lay.setSpacing(4)
        self._attach_btn = QPushButton("+")
        self._attach_btn.setFixedSize(30, 30)
        self._attach_btn.setToolTip("Attach a file")
        self._attach_btn.clicked.connect(self._browse)
        self._field = QLineEdit()
        self._field.setPlaceholderText(f"Ask {self._name}")
        self._field.setFont(theme.font(theme.BODY))
        self._field.returnPressed.connect(self.send)
        self._mic_btn = MicButton()
        self._mic_btn.setToolTip("Mute or unmute the microphone (F4)")
        self._mic_btn.clicked.connect(self.toggle_mute)
        if self._orb is not None:
            self._orb.level.connect(self._mic_btn.set_level)
        self._stop_btn = QPushButton("Stop")
        self._stop_btn.clicked.connect(lambda: self._bus.publish(Interrupt()))
        self._send_btn = QPushButton("Send")
        self._send_btn.setObjectName("primary")
        self._send_btn.clicked.connect(self.send)
        for w in (self._attach_btn, self._field, self._mic_btn, self._stop_btn, self._send_btn):
            lay.addWidget(w, 1 if w is self._field else 0)
        col.addWidget(bar, 0, centre)

        self._file_lbl = self._label("", theme.SMALL, "text_dim")
        self._file_lbl.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._file_lbl.setFixedHeight(16)
        col.addWidget(self._file_lbl)
        return col

    def _footer(self) -> QWidget:
        bar = QWidget()
        bar.setObjectName("alfredFooter")
        bar.setAttribute(Qt.WidgetAttribute.WA_StyledBackground, True)
        bar.setFixedHeight(26)
        lay = QHBoxLayout(bar)
        lay.setContentsMargins(12, 0, 12, 0)
        self._audio_lbl = self._label("", theme.SMALL, "text_dim")
        lay.addWidget(self._audio_lbl)
        lay.addStretch(1)
        lay.addWidget(self._label(FOOTER_HINT, theme.SMALL, "text_dim"))
        return bar

    # ---- bus -> window -----------------------------------------------------
    def status_word(self) -> str:
        return "Muted" if self._muted else STATUS_WORDS.get(self._state, "Ready")

    def _refresh_status(self) -> None:
        word = self.status_word()
        self._status_lbl.setText(word)
        self._status_lbl.setStyleSheet(
            f"color: {theme.PALETTE[_STATUS_COLOURS.get(word, 'text_dim')]};")
        self._mic_btn.setText("Muted" if self._muted or self._state == "muted" else "Mic on")

    def _on_state(self, event: StateChanged) -> None:
        self._state = event.state
        self._refresh_status()

    def _set_muted(self, muted: bool) -> None:
        self._muted = bool(muted)
        self._refresh_status()

    def _on_link(self, event: LinkStatus) -> None:
        offline = event.status == "offline"
        text = "" if event.status == "online" else (
            event.detail or ("Offline" if offline else "Connecting"))
        if offline and event.retry_in_s > 0:
            text += f" \u00b7 retry in {int(round(event.retry_in_s))} s"
        self._link_lbl.setText(elide(text, 80))
        self._link_lbl.setVisible(bool(text))
        self._retry_btn.setVisible(offline)

    def _on_transcript(self, event: Transcript) -> None:
        if event.role == "user":
            self._you_lbl.setText("You said: " + elide(event.text, YOU_CHARS))
        elif event.role == "alfred":
            self._caption_lbl.setText(elide(event.text, CAPTION_CHARS))

    def _on_audio(self, event: AudioStatus) -> None:
        self._audio_lbl.setText("Audio ready" if event.ok
                                else elide("Audio: " + (event.detail or "unavailable"), 80))
        self._audio_lbl.setToolTip(f"In: {event.input_name or 'default'}\n"
                                   f"Out: {event.output_name or 'default'}")

    def _on_cleared(self, _event: ChatCleared) -> None:
        self._caption_lbl.setText("Standing by.")
        self._you_lbl.setText("")
        self._file_lbl.setText("")

    def _on_config(self, event: ConfigChanged) -> None:
        if "assistant_name" in event.keys:
            self._name = self._config.assistant_name or "Alfred"
            self._name_lbl.setText(self._name)
            self._field.setPlaceholderText(f"Ask {self._name}")
            self.setWindowTitle(f"{self._name.upper()} \u2014 MARK-XI")
        if "ui_frosted" in event.keys and self.isVisible():
            self._apply_frost()

    def _on_shutdown(self, _event: ShuttingDown) -> None:
        self._quitting = True
        self.close()

    # ---- window -> bus -----------------------------------------------------
    def send(self) -> None:
        text = self._field.text().strip()
        self._field.clear()
        if text:
            self._bus.publish(UserText(text))

    def toggle_mute(self) -> None:
        self._bus.publish(SetMuted(not (self._muted or self._state == "muted")))

    def on_escape(self) -> None:
        for overlay in reversed(self._overlays):
            try:
                if overlay.wants_escape():
                    overlay.on_escape()
                    return
            except Exception:
                _log.exception("overlay escape failed")
        self._bus.publish(Interrupt())

    def toggle_fullscreen(self) -> None:
        self.showNormal() if self.isFullScreen() else self.showFullScreen()

    def open_settings(self) -> None:
        if self.settings_sheet is not None:
            self.settings_sheet.open()

    def attach(self, path: str) -> None:
        if not path or not Path(path).is_file():
            return
        self.current_file = path
        self._file_lbl.setText(elide("Attached " + Path(path).name, 90))
        self._bus.publish(FileAttached(path))

    def _pick_file(self) -> str:
        return QFileDialog.getOpenFileName(self, "Attach a file")[0]

    def _browse(self) -> None:
        self.attach(self._pick_file())

    # ---- Qt events ---------------------------------------------------------
    def dragEnterEvent(self, event: Any) -> None:
        if any(u.isLocalFile() for u in event.mimeData().urls()):
            event.acceptProposedAction()

    def dropEvent(self, event: Any) -> None:
        for url in event.mimeData().urls():
            if url.isLocalFile():
                event.acceptProposedAction()
                self.attach(url.toLocalFile())
                return

    def _place_overlays(self) -> None:
        for overlay in self._overlays:
            try:
                overlay.place(self._host.rect())
            except Exception:       # an exception escaping a Qt event aborts the process
                _log.exception("overlay place failed")

    def resizeEvent(self, event: Any) -> None:
        super().resizeEvent(event)
        self._place_overlays()

    def _apply_frost(self) -> None:
        frost.apply(self, self._platform, bool(self._config.get("ui_frosted", True)))

    def _tick_clock(self) -> None:
        self._clock_lbl.setText(time.strftime("%H:%M"))
        self._clock_lbl.setToolTip(time.strftime("%A, %d %B %Y"))
        if self.isVisible() and not self.isMinimized():
            self._clock_timer.start(int((60.0 - time.time() % 60.0) * 1000) + 50)

    def showEvent(self, event: Any) -> None:
        super().showEvent(event)
        QTimer.singleShot(0, self._apply_frost)     # Qt's show resets the native blur
        self._tick_clock()

    def hideEvent(self, event: Any) -> None:
        super().hideEvent(event)
        self._clock_timer.stop()

    def changeEvent(self, event: Any) -> None:
        super().changeEvent(event)
        if event.type() == QEvent.Type.WindowStateChange and hasattr(self, "_clock_timer"):
            if self._orb is not None:
                self._orb.sync()
            if self.isMinimized():
                self._clock_timer.stop()
            elif self.isVisible():
                self._tick_clock()

    def closeEvent(self, event: Any) -> None:
        if self._quitting:
            for unsubscribe in self._unsubs:
                unsubscribe()
            self._unsubs = []
            event.accept()
            return
        event.ignore()                  # the first close never destroys the window
        self.hide()
        if not self.hide_on_close:      # no tray to come back from: closing means quitting
            self._bus.publish(QuitRequested())
