"""The centrepiece: a faint emblem, a rotating wireframe globe and a level ring.

Idle cost rule: it repaints on a state change, and from ONE 30 Hz timer that runs only
while speaking or listening with the window visible and not minimised."""
from __future__ import annotations

import math
import time
from functools import lru_cache
from typing import Any

from PyQt6.QtCore import QLineF, QRectF, Qt, QTimer, pyqtSignal
from PyQt6.QtGui import QColor, QImage, QPainter, QPen, QPixmap
from PyQt6.QtWidgets import QWidget

from alfred import log, paths
from alfred.bus import Interrupt, StateChanged, ToggleAwake
from alfred.ui import theme
from alfred.ui.app import qt_post

_log = log.get("ui.orb")
ANIMATED = ("speaking", "listening")
_Unit = tuple[float, float, float]


@lru_cache(maxsize=4)
def _lat_units(rings: int, samples: int) -> list[tuple[bool, list[_Unit]]]:
    """Unit-sphere points of the latitude rings (-70..70 degrees); flag marks the equator."""
    step = 140.0 / max(1, rings - 1)
    out = []
    for i in range(rings):
        deg = -70.0 + i * step
        lat = math.radians(deg)
        pts = [(math.cos(lat) * math.sin(lon), -math.sin(lat), math.cos(lat) * math.cos(lon))
               for lon in (math.radians(k * 360.0 / samples) for k in range(samples + 1))]
        out.append((abs(deg) < step * 0.45, pts))
    return out


@lru_cache(maxsize=4)
def _mer_units(meridians: int, samples: int) -> list[list[_Unit]]:
    """Unit-sphere points of the meridians (-85..85 degrees)."""
    out = []
    for m in range(meridians):
        lon = math.radians(m * 360.0 / meridians)
        out.append([(math.cos(lat) * math.sin(lon), -math.sin(lat), math.cos(lat) * math.cos(lon))
                    for lat in (math.radians(-85.0 + k * 170.0 / samples)
                                for k in range(samples + 1))])
    return out


def globe_radius(width: float, height: float) -> float:
    return max(40.0, min(160.0, 0.32 * min(width, height)))


def _blend(col: QColor, a: float) -> QColor:
    """col faded towards the background; opaque, so overlapping lines do not add up."""
    bg, a = theme.color("bg"), max(0.0, min(1.0, a))
    return QColor(*(int(b + (c - b) * a) for b, c in
                    ((bg.red(), col.red()), (bg.green(), col.green()), (bg.blue(), col.blue()))))


class Orb(QWidget):
    level = pyqtSignal(float, bool)    # (smoothed 0..1, listening); same-thread, for the mic button

    def __init__(self, bus: Any, config: Any, meter: Any, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self._bus, self._meter = bus, meter
        self.state = "initialising"
        self._amp = 0.0
        self._phase = 0.0
        self._last = 0.0
        self._emblem: QPixmap | None = None
        self._emblem_size = 0
        self.setMinimumSize(120, 120)
        self._timer = QTimer(self)
        self._timer.setInterval(33)
        self._timer.timeout.connect(self._tick)
        unsubscribe = bus.subscribe(StateChanged, self._on_state, post=qt_post)
        self.destroyed.connect(lambda *_: unsubscribe())

    # ---- animation ---------------------------------------------------------
    def timer_active(self) -> bool:
        return self._timer.isActive()

    def sync(self) -> None:
        """Start or stop the timer for the current state and visibility. The window calls
        this when it is minimised or restored; show, hide and state changes call it here."""
        want = (self.state in ANIMATED and self.isVisible()
                and not self.window().isMinimized())
        if want and not self._timer.isActive():
            self._last = time.monotonic()
            self._timer.start()
        elif not want and self._timer.isActive():
            self._timer.stop()

    def _on_state(self, event: StateChanged) -> None:
        self.state = event.state
        if self.state not in ANIMATED:
            self._amp = 0.0
            self.level.emit(0.0, False)
        self.sync()
        self.update()

    def _tick(self) -> None:
        now = time.monotonic()
        dt, self._last = min(0.10, now - self._last), now
        raw = self._meter.out if self.state == "speaking" else self._meter.mic
        self._amp += (max(0.0, min(1.0, float(raw))) - self._amp) * 0.45
        self._phase += dt * (1.0 + self._amp * 3.5)       # spins faster with the voice
        self.level.emit(self._amp, self.state == "listening")
        self.update()

    def showEvent(self, event: Any) -> None:
        super().showEvent(event)
        self.sync()

    def hideEvent(self, event: Any) -> None:
        super().hideEvent(event)
        self.sync()

    def mouseDoubleClickEvent(self, event: Any) -> None:
        self._bus.publish(Interrupt() if self.state == "speaking" else ToggleAwake())

    # ---- painting ----------------------------------------------------------
    def _emblem_pixmap(self, size: int) -> QPixmap | None:
        if self._emblem is None or self._emblem_size != size:
            self._emblem_size = size
            image = QImage(str(paths.emblem_file()))
            if image.isNull():
                self._emblem = QPixmap()
            else:           # grey it: the palette has no hue
                image = image.scaled(size, size, Qt.AspectRatioMode.KeepAspectRatio,
                                     Qt.TransformationMode.SmoothTransformation)
                grey = image.convertToFormat(QImage.Format.Format_Grayscale8).convertToFormat(
                    QImage.Format.Format_ARGB32)
                grey.setAlphaChannel(image.convertToFormat(QImage.Format.Format_Alpha8))
                self._emblem = QPixmap.fromImage(grey)
        return None if self._emblem.isNull() else self._emblem

    def paintEvent(self, event: Any) -> None:
        p = QPainter(self)
        try:
            self._paint(p)
        except Exception:       # an exception escaping paintEvent aborts the process
            _log.exception("orb paint failed")
        finally:
            p.end()

    def _paint(self, p: QPainter) -> None:
        p.setRenderHint(QPainter.RenderHint.Antialiasing)
        w, h = float(self.width()), float(self.height())
        cx, cy, r = w / 2.0, h / 2.0, globe_radius(w, h)
        amp, sleeping = self._amp, self.state == "sleeping"
        main = theme.color("muted_c" if self.state == "muted" else "pri")
        if sleeping or self.state == "offline":
            main = theme.color("pri_dim")

        pm = self._emblem_pixmap(max(1, int(r * 1.2)))
        if pm is not None:
            p.setOpacity(0.35 + 0.10 * math.sin(self._phase * 3.0))
            p.drawPixmap(int(cx - pm.width() / 2), int(cy - pm.height() / 2), pm)
            p.setOpacity(1.0)

        p.setBrush(Qt.BrushStyle.NoBrush)
        circle = QRectF(cx - r, cy - r, r * 2, r * 2)
        if amp > 0.02:                                     # level ring
            grow = r * (0.10 + 0.14 * amp)
            p.setPen(QPen(_blend(main, 0.25 + 0.60 * amp), 1.0 + 2.0 * amp))
            p.drawEllipse(circle.adjusted(-grow, -grow, grow, grow))
        p.setPen(QPen(_blend(main, 0.38 + 0.28 * amp), 2.2))
        p.drawEllipse(circle)
        p.setPen(QPen(_blend(main, 0.88), 1.2))
        p.drawEllipse(circle)

        yaw = (self._phase * 0.30) % (2 * math.pi)
        pitch = math.radians(22.0 + 4.0 * math.sin(self._phase * 0.18))
        cos_p, sin_p, cos_y, sin_y = math.cos(pitch), math.sin(pitch), math.cos(yaw), math.sin(yaw)

        def segments(units: list[_Unit]) -> tuple[list[QLineF], list[QLineF]]:
            front: list[QLineF] = []
            back: list[QLineF] = []
            pts = []
            for ux, uy, uz in units:
                x1 = ux * cos_y + uz * sin_y
                z1 = -ux * sin_y + uz * cos_y
                pts.append((cx + r * x1, cy + r * (uy * cos_p - z1 * sin_p),
                            uy * sin_p + z1 * cos_p))
            for a, b in zip(pts, pts[1:]):
                (front if a[2] + b[2] >= 0 else back).append(QLineF(a[0], a[1], b[0], b[1]))
            return front, back

        wire = _blend(main, 0.70 + 0.30 * amp)
        dim = _blend(main, 0.15)
        for equator, units in _lat_units(3 if sleeping else 4, 36 if sleeping else 40):
            front, back = segments(units)
            p.setPen(QPen(wire, 1.6 if equator else 1.3))
            p.drawLines(front)
            p.setPen(QPen(dim, 0.9, Qt.PenStyle.DotLine if equator else Qt.PenStyle.SolidLine))
            p.drawLines(back)
        fronts: list[QLineF] = []
        backs: list[QLineF] = []
        for units in _mer_units(4 if sleeping else 6, 28):
            front, back = segments(units)
            fronts += front
            backs += back
        p.setPen(QPen(_blend(main, 0.65 + 0.30 * amp), 1.2))
        p.drawLines(fronts)
        p.setPen(QPen(_blend(main, 0.12), 0.8))
        p.drawLines(backs)
