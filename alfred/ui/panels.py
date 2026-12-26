"""Self-managing overlays: each subscribes to its own bus events, shows and hides itself,
and is positioned by the window through place(). Qt main thread only."""
from __future__ import annotations

import math
import time
from typing import Any, Callable

from PyQt6.QtCore import QRect, QSize, Qt, QTimer
from PyQt6.QtGui import QImageReader, QPixmap
from PyQt6.QtWidgets import (QHBoxLayout, QLabel, QPlainTextEdit, QPushButton, QVBoxLayout,
                             QWidget)

from alfred.bus import (CloseImage, ConfirmAnswered, ConfirmClosed, ConfirmRequested,
                        CrashReported, FocusChanged, MusicState, PhoneLinked, RemindersChanged,
                        ShowContent, ShowImage, Toast, WatchChanged)
from alfred.ui.app import qt_post
from alfred.ui.theme import PALETTE, font, stylesheet

MAX_TOASTS = 3
TOAST_MS = {"info": 4000, "warn": 6000, "error": 9000}
TOP = 52                      # just under the 44 px header
_MAX_DECODE = (1920, 1440)    # never hold a camera-sized bitmap in memory


def apply_style(widget: QWidget, extra: str = "") -> None:
    """The one grey panel look: same tints as the window, no hue."""
    p = PALETTE
    widget.setObjectName("overlay")
    widget.setAttribute(Qt.WidgetAttribute.WA_StyledBackground, True)
    widget.setFont(font(10))
    widget.setStyleSheet(
        stylesheet()
        + f"QWidget#overlay {{ background: {p['panel']}; border: 1px solid {p['border_a']};"
          " border-radius: 10px; }"
        + f"QLabel {{ color: {p['text']}; background: transparent; border: none; }}"
        + f"QLabel[dim=\"true\"] {{ color: {p['text_dim']}; }}"
        + f"QPlainTextEdit, QLineEdit, QComboBox {{ color: {p['text']}; background: {p['panel2']};"
          f" border: 1px solid {p['border_a']}; border-radius: 6px; padding: 4px 8px; }}"
        + f"QPushButton {{ border: 1px solid {p['border_a']}; }}"
        + f"QCheckBox {{ color: {p['text_med']}; background: transparent; }}"
        + extra)


def centre(widget: QWidget, host: QRect, w: int, h: int, top: int | None = None) -> None:
    """Geometry of a w x h box centred in the host (or hung from `top`), kept inside it."""
    w, h = max(1, min(w, host.width())), max(1, min(h, host.height()))
    y = host.y() + (host.height() - h) // 2 if top is None else host.y() + top
    widget.setGeometry(host.x() + (host.width() - w) // 2, y, w, h)


def fit_size(w: int, h: int, max_w: int, max_h: int) -> tuple[int, int]:
    """Largest size with the same aspect that fits the box. Never enlarges."""
    if w <= 0 or h <= 0:
        return 0, 0
    scale = min(1.0, max(1, max_w) / w, max(1, max_h) / h)
    return max(1, int(w * scale)), max(1, int(h * scale))


def short(text: Any, limit: int) -> str:
    flat = " ".join(str(text).split())
    return flat if len(flat) <= limit else flat[:limit - 1].rstrip() + "…"


def _dim(label: QLabel) -> QLabel:
    label.setProperty("dim", True)
    return label


class Overlay(QWidget):
    """Base for every child widget the window places over its centre."""

    def __init__(self, bus: Any, config: Any, parent: Any) -> None:
        super().__init__(parent)
        self.bus, self.config = bus, config
        unsubs: list[Callable[[], None]] = []
        self._unsubs = unsubs
        self.destroyed.connect(lambda *_: [u() for u in unsubs])   # must not capture self
        self.hide()

    def subscribe(self, etype: type, handler: Callable[[Any], None]) -> None:
        """Handler runs on the Qt thread; the subscription dies with the widget."""
        self._unsubs.append(self.bus.subscribe(etype, handler, post=qt_post))

    def place(self, host_rect: QRect) -> None:
        hint = self.sizeHint()
        centre(self, host_rect, hint.width(), hint.height())

    def wants_escape(self) -> bool:
        return not self.isHidden()

    def on_escape(self) -> None:
        self.hide()

    def replace(self) -> None:
        """Re-place after the content changed size."""
        host = self.parentWidget()
        if host is not None:
            self.place(host.rect())

    def reveal(self) -> None:
        self.show()
        self.raise_()
        self.replace()


class ContentPanel(Overlay):
    """ShowContent: a titled, scrollable plain-text panel."""

    def __init__(self, bus: Any, config: Any, parent: Any) -> None:
        super().__init__(bus, config, parent)
        apply_style(self)
        self.title = QLabel(self)
        self.title.setFont(font(13, 600))
        self.body = QPlainTextEdit(self)
        self.body.setReadOnly(True)
        self.close_button = QPushButton("Close", self)
        self.close_button.clicked.connect(self.on_escape)
        head = QHBoxLayout()
        head.addWidget(self.title, 1)
        head.addWidget(self.close_button)
        box = QVBoxLayout(self)
        box.setContentsMargins(16, 12, 16, 16)
        box.addLayout(head)
        box.addWidget(self.body, 1)
        self.subscribe(ShowContent, self._on_show)

    def _on_show(self, event: ShowContent) -> None:
        self.title.setText(short(event.title or "Details", 80))
        self.body.setPlainText(event.text)
        self.reveal()

    def place(self, host_rect: QRect) -> None:
        centre(self, host_rect, min(720, host_rect.width() - 80),
               min(520, host_rect.height() - 120))


class ConfirmBanner(Overlay):
    """ConfirmRequested -> Yes / No -> ConfirmAnswered. Only a human click says Yes."""

    def __init__(self, bus: Any, config: Any, parent: Any) -> None:
        super().__init__(bus, config, parent)
        apply_style(self, f"QWidget#overlay {{ border-color: {PALETTE['border_b']}; }}")
        self._key, self._deadline = "", 0.0
        self.title, self.detail = QLabel(self), QLabel(self)
        self.title.setFont(font(13, 600))
        self.countdown = _dim(QLabel(self))
        self.yes = QPushButton("Yes, do it", self)
        self.no = QPushButton("No", self)
        self.yes.clicked.connect(lambda: self._answer(True))
        self.no.clicked.connect(lambda: self._answer(False))
        buttons = QHBoxLayout()
        buttons.addWidget(self.countdown, 1)
        buttons.addWidget(self.no)
        buttons.addWidget(self.yes)
        box = QVBoxLayout(self)
        box.setContentsMargins(16, 12, 16, 12)
        for label in (self.title, self.detail):
            label.setWordWrap(True)
            box.addWidget(label)
        box.addLayout(buttons)
        self.timer = QTimer(self)          # runs only between showEvent and hideEvent
        self.timer.setInterval(1000)
        self.timer.timeout.connect(self._tick)
        self.subscribe(ConfirmRequested, self._on_request)
        self.subscribe(ConfirmClosed, self._on_closed)

    def _on_request(self, event: ConfirmRequested) -> None:
        self._key, self._deadline = event.key, time.monotonic() + event.timeout_s
        self.title.setText(short(event.title, 120))
        self.detail.setText(short(event.detail, 400))
        self.detail.setVisible(bool(event.detail.strip()))
        self._tick()
        self.reveal()
        self.no.setFocus()                 # Return must never mean Yes

    def _on_closed(self, event: ConfirmClosed) -> None:
        if event.key == self._key:         # covers "expired": the legacy banner stayed up
            self._key = ""
            self.hide()

    def _answer(self, accepted: bool) -> None:
        key, self._key = self._key, ""
        self.hide()
        if key:
            self.bus.publish(ConfirmAnswered(key, accepted))

    def _tick(self) -> None:
        left = max(0, math.ceil(self._deadline - time.monotonic()))
        self.countdown.setText(f"Expires in {left} s" if left else "Expiring")
        if not left:
            self.timer.stop()

    def showEvent(self, event: Any) -> None:
        super().showEvent(event)
        if self._key:
            self._tick()
            self.timer.start()

    def hideEvent(self, event: Any) -> None:
        self.timer.stop()
        super().hideEvent(event)

    def place(self, host_rect: QRect) -> None:
        w = min(430, host_rect.width() - 32)
        centre(self, host_rect, w, max(self.heightForWidth(w), self.sizeHint().height()), TOP + 8)

    def on_escape(self) -> None:
        self._answer(False)


class ToastStrip(Overlay):
    """Toast and CrashReported: at most three stacked lines, each gone after a few seconds."""

    def __init__(self, bus: Any, config: Any, parent: Any) -> None:
        super().__init__(bus, config, parent)
        self.setAttribute(Qt.WidgetAttribute.WA_TransparentForMouseEvents, True)
        self.setFont(font(10))
        self.items: list[QLabel] = []
        self._box = QVBoxLayout(self)
        self._box.setContentsMargins(0, 0, 0, 0)
        self._box.setSpacing(6)
        self.subscribe(Toast, lambda e: self.add(e.text, e.level))
        self.subscribe(CrashReported, lambda e: self.add(e.summary, "error"))

    def add(self, text: str, level: str = "info") -> None:
        text = short(text, 240)
        if not text:
            return
        while len(self.items) >= MAX_TOASTS:
            self.dismiss(self.items[0])
        p = PALETTE
        edge = {"warn": p["border_b"], "error": p["text_bright"]}.get(level, p["border_a"])
        label = QLabel(text, self)
        label.setWordWrap(True)
        label.setStyleSheet(f"color: {p['text']}; background: {p['panel2']};"
                            f" border: 1px solid {edge}; border-radius: 8px; padding: 7px 10px;")
        timer = QTimer(label)
        timer.setSingleShot(True)
        timer.timeout.connect(lambda: self.dismiss(label))
        timer.start(TOAST_MS.get(level, TOAST_MS["info"]))
        label.timer = timer
        self._box.addWidget(label)
        self.items.append(label)
        self.reveal()

    def dismiss(self, label: QLabel) -> None:
        if label not in self.items:
            return
        self.items.remove(label)
        label.timer.stop()
        self._box.removeWidget(label)
        label.hide()
        label.deleteLater()
        self.setVisible(bool(self.items))
        self.replace()

    def place(self, host_rect: QRect) -> None:
        w = max(1, min(340, host_rect.width() - 32))
        h = max(1, self._box.heightForWidth(w), self._box.minimumSize().height())
        self.setGeometry(host_rect.right() - 16 - w, host_rect.y() + TOP, w, h)

    def wants_escape(self) -> bool:
        return False                       # Esc is for panels and for interrupting


class ImageView(Overlay):
    """ShowImage / CloseImage: one picture scaled to fit, with its caption."""

    def __init__(self, bus: Any, config: Any, parent: Any) -> None:
        super().__init__(bus, config, parent)
        apply_style(self)
        self.pixmap, self.image = QPixmap(), QLabel(self)
        self.image.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self.caption = _dim(QLabel(self))
        self.close_button = QPushButton("Close", self)
        self.close_button.clicked.connect(self.on_escape)
        foot = QHBoxLayout()
        foot.addWidget(self.caption, 1)
        foot.addWidget(self.close_button)
        box = QVBoxLayout(self)
        box.setContentsMargins(12, 12, 12, 10)
        box.addWidget(self.image, 1, Qt.AlignmentFlag.AlignCenter)
        box.addLayout(foot)
        self.subscribe(ShowImage, self._on_show)
        self.subscribe(CloseImage, lambda e: self.on_escape())

    def _on_show(self, event: ShowImage) -> None:
        reader = QImageReader(event.path)
        reader.setAutoTransform(True)
        size = reader.size()
        if size.isValid():                 # decode at screen size, not at sensor size
            reader.setScaledSize(QSize(*fit_size(size.width(), size.height(), *_MAX_DECODE)))
        self.pixmap = QPixmap.fromImage(reader.read())
        count = f"{event.index + 1} of {event.total}" if event.total > 1 else ""
        caption = event.caption if not self.pixmap.isNull() else "I could not open that image."
        self.caption.setText(short(": ".join(x for x in (count, caption) if x), 160))
        self.reveal()

    def on_escape(self) -> None:
        self.hide()
        self.pixmap = QPixmap()            # give the bitmap back
        self.image.clear()

    def place(self, host_rect: QRect) -> None:
        if self.isHidden():                # never rescale a picture nobody is looking at
            return
        w, h = fit_size(self.pixmap.width(), self.pixmap.height(),
                        host_rect.width() - 104, host_rect.height() - 170)
        if w:
            self.image.setPixmap(self.pixmap.scaled(
                w, h, Qt.AspectRatioMode.KeepAspectRatio,
                Qt.TransformationMode.SmoothTransformation))
        self.image.setFixedSize(max(w, 280), max(h, 40))
        centre(self, host_rect, max(w, 280) + 24, max(h, 40) + 66)


class StatusPills(Overlay):
    """Small pills for what is running in the background. Hidden when nothing is."""

    def __init__(self, bus: Any, config: Any, parent: Any) -> None:
        super().__init__(bus, config, parent)
        self.setAttribute(Qt.WidgetAttribute.WA_TransparentForMouseEvents, True)
        self.setFont(font(8.5))
        p = PALETTE
        self.setStyleSheet(f"QLabel {{ color: {p['text_med']}; background: {p['panel2']};"
                           f" border: 1px solid {p['border_a']}; border-radius: 9px;"
                           " padding: 2px 9px; }")
        row = QHBoxLayout(self)
        row.setContentsMargins(0, 0, 0, 0)
        row.setSpacing(6)
        self.pills: dict[str, QLabel] = {}
        for name in ("focus", "reminders", "watch", "music", "phone"):
            self.pills[name] = pill = QLabel(self)
            pill.hide()
            row.addWidget(pill)
        self._focus: FocusChanged | None = None
        self.timer = QTimer(self)          # one shot per minute, only during a running session
        self.timer.setSingleShot(True)
        self.timer.timeout.connect(self._show_focus)
        self.subscribe(RemindersChanged, lambda e: self._set("reminders", "" if e.count < 1 else (
            f"{e.count} reminder{'' if e.count == 1 else 's'}"
            + (f": {e.next_text}" if e.next_text else ""))))
        self.subscribe(WatchChanged, lambda e: self._set("watch", "" if e.count < 1 else (
            f"Watching {e.count}" + (f": {e.summary}" if e.summary else ""))))
        self.subscribe(MusicState, lambda e: self._set("music", "" if not e.playing else (
            f"Playing: {e.track}" if e.track else "Music playing")))
        self.subscribe(PhoneLinked,
                       lambda e: self._set("phone", "Phone linked" if e.linked else ""))
        self.subscribe(FocusChanged, self._show_focus)

    def _set(self, name: str, text: str) -> None:
        pill = self.pills[name]
        pill.setText(short(text, 48))
        pill.setVisible(bool(text))
        active = any(not p.isHidden() for p in self.pills.values())
        self.setVisible(active)
        if active:
            self.replace()

    def _show_focus(self, new: FocusChanged | None = None) -> None:
        event = self._focus = new or self._focus     # the timer calls with nothing new
        self.timer.stop()
        if event is None or not event.active:
            return self._set("focus", "")
        label = short(event.label or "Focus", 28)
        left = event.ends_at - time.time()
        if event.paused or left <= 0:
            return self._set("focus", f"{label}: paused" if event.paused else label)
        minutes = math.ceil(left / 60)
        self._set("focus", f"{label}: {minutes} min")
        self.timer.start(int((left - (minutes - 1) * 60) * 1000) + 250)   # next minute boundary

    def place(self, host_rect: QRect) -> None:
        hint = self.sizeHint()
        self.setGeometry(host_rect.x() + 16, host_rect.y() + TOP,
                         max(1, min(hint.width(), host_rect.width() - 32)), max(1, hint.height()))

    def wants_escape(self) -> bool:
        return False
