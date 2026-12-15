"""
core/hud_video/surface.py — HudVideoSurface widget.

A QWidget that hosts the video view (drawn by ALFRED) + on-theme loading chrome.
Sits in slot 2 of MainWindow._hud_cam_stack.

When IDLE:  invisible (stack shows HudCanvas)
When RESOLVING / LOADING:  spinner + status text in HUD palette
When PLAYING / PAUSED:  the video view fills the region
When ERROR:  brief error flash then IDLE

Theme integration: reads C.PRI, C.PRI_DIM, C.BG, C.TEXT_DIM from ui.py
class C at construction. A theme switch triggers a stylesheet refresh.
"""

from __future__ import annotations

import math
import sys
import time
import logging
from typing import TYPE_CHECKING

from PyQt6.QtCore import QPoint, QRect, Qt, QTimer, pyqtSignal
from PyQt6.QtGui import QColor, QFont, QImage, QPainter, QPen
from PyQt6.QtMultimedia import QVideoFrame, QVideoSink
from PyQt6.QtWidgets import (
    QHBoxLayout,
    QLabel,
    QSizePolicy,
    QStackedWidget,
    QVBoxLayout,
    QWidget,
    QPushButton,
)

from .controller import HudVideoController, VideoState

if TYPE_CHECKING:
    pass

log = logging.getLogger(__name__)

# ---------------------------------------------------------------------------
# Named constants
# ---------------------------------------------------------------------------

SURFACE_SPINNER_INTERVAL_MS: int = 40   # ~25 fps spinner animation
SURFACE_MUTE_INDICATOR_TIMEOUT_MS: int = 2_000  # "MUTED" badge auto-hide
SURFACE_TOAST_DURATION_MS: int = 1_800  # HUD toast display duration


# ---------------------------------------------------------------------------
# Internal: animated spinner widget (no emoji spam, on-theme)
# ---------------------------------------------------------------------------

class _SpinnerWidget(QWidget):
    """Minimal ALFRED-style spinner: rotating arc in theme primary colour."""

    def __init__(self, parent: QWidget | None = None) -> None:
        """Create the fixed-size spinner and its rotation timer."""
        super().__init__(parent)
        self.setFixedSize(56, 56)
        self._angle: float = 0.0
        self._timer = QTimer(self)
        self._timer.setInterval(SURFACE_SPINNER_INTERVAL_MS)
        self._timer.timeout.connect(self._tick)
        self._color = QColor("#00D4FF")  # refreshed on theme change

    def start(self) -> None:
        """Start the rotation timer."""
        self._timer.start()

    def stop(self) -> None:
        """Stop the rotation timer."""
        self._timer.stop()

    def set_color(self, color: QColor) -> None:
        """Set the arc colour used on the next paint."""
        self._color = color

    def _tick(self) -> None:
        """Advance the spinner angle by 6 degrees and repaint."""
        self._angle = (self._angle + 6.0) % 360.0
        self.update()

    def paintEvent(self, _event) -> None:
        """Paint a dim background ring and a spinning 240-degree arc."""
        p = QPainter(self)
        p.setRenderHint(QPainter.RenderHint.Antialiasing)
        w, h = self.width(), self.height()
        r = min(w, h) / 2 - 4

        # Background ring
        pen = QPen(self._color.darker(250))
        pen.setWidth(3)
        pen.setCapStyle(Qt.PenCapStyle.RoundCap)
        p.setPen(pen)
        p.drawEllipse(
            int(w / 2 - r), int(h / 2 - r), int(r * 2), int(r * 2)
        )

        # Spinning arc
        pen.setColor(self._color)
        pen.setWidth(3)
        p.setPen(pen)
        start_angle = int(self._angle * 16)
        span_angle = int(240 * 16)
        p.drawArc(
            int(w / 2 - r), int(h / 2 - r), int(r * 2), int(r * 2),
            start_angle, span_angle,
        )
        p.end()


# ---------------------------------------------------------------------------
# HudVideoSurface
# ---------------------------------------------------------------------------

class _FrameView(QWidget):
    """The video, drawn by ALFRED itself from the player's frames. A native QVideoWidget
    is a separate OS view on the Mac that covers ALFRED's panels and popups; this paints
    like any widget, so they stack above it. Several views can share one sink (fullscreen)."""

    def __init__(self, sink: QVideoSink | None = None, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.sink = sink or QVideoSink(self)
        self._img = QImage()
        self.sink.videoFrameChanged.connect(self._on_frame)
        self.setAttribute(Qt.WidgetAttribute.WA_OpaquePaintEvent)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Expanding)

    def _on_frame(self, frame: QVideoFrame) -> None:
        if self.isVisible():        # shortcut: converts every frame on the CPU; fine at HUD sizes
            self._img = frame.toImage()
            self.update()

    def paintEvent(self, _event) -> None:
        p = QPainter(self)
        p.fillRect(self.rect(), Qt.GlobalColor.black)
        if not self._img.isNull():
            size = self._img.size().scaled(self.size(), Qt.AspectRatioMode.KeepAspectRatio)
            r = QRect(QPoint((self.width() - size.width()) // 2, (self.height() - size.height()) // 2), size)
            p.setRenderHint(QPainter.RenderHint.SmoothPixmapTransform)
            p.drawImage(r, self._img)


class _FullscreenView(_FrameView):
    """The same video filling the screen. Esc, a double-click or the button leaves."""

    closed = pyqtSignal()

    def __init__(self, sink: QVideoSink) -> None:
        super().__init__(sink)
        self.setWindowTitle("ALFRED video")
        self.setCursor(Qt.CursorShape.BlankCursor)

    def keyPressEvent(self, e) -> None:
        if e.key() in (Qt.Key.Key_Escape, Qt.Key.Key_F):
            self.close()
        else:
            super().keyPressEvent(e)

    def mouseDoubleClickEvent(self, _e) -> None:
        self.close()

    def closeEvent(self, e) -> None:
        self.closed.emit()
        super().closeEvent(e)


class HudVideoSurface(QWidget):
    """Replaces (via QStackedWidget) the HudCanvas during video playback.

    Layout:
        _content_stack (QStackedWidget):
            0 -> _loading_panel  (spinner + status label)
            1 -> _video_widget   (_FrameView — fills region when playing)
            2 -> _error_panel    (brief flash)
    """

    # Emitted when the close/stop button is clicked on the surface
    stop_requested = pyqtSignal()

    def __init__(
        self,
        controller: HudVideoController,
        parent: QWidget | None = None,
    ) -> None:
        """Set up mute-badge and toast hide timers, build the UI, and connect the controller."""
        super().__init__(parent)
        self._controller = controller
        self._mute_hide_timer = QTimer(self)
        self._mute_hide_timer.setSingleShot(True)
        self._mute_hide_timer.timeout.connect(self._hide_mute_badge)

        self._toast_timer = QTimer(self)
        self._toast_timer.setSingleShot(True)
        self._toast_timer.timeout.connect(self._hide_toast)

        self._fullscreen: _FullscreenView | None = None
        self._build_ui()
        self._connect_controller()
        theme = getattr(sys.modules.get("ui"), "C", None)    # the active theme (it was never applied)
        if theme is not None:
            self.apply_theme(theme.PRI, theme.PRI_DIM, theme.BG, theme.TEXT_DIM)

    # ------------------------------------------------------------------
    # Public API
    # ------------------------------------------------------------------

    def show_toast(self, text: str) -> None:
        """Display a tactical toast overlay over the video."""
        from core.thread_safety import is_gui_thread, run_on_gui_thread
        if not is_gui_thread():
            run_on_gui_thread(self.show_toast, text)
            return
        if not text or not self._toast_lbl or not self._toast_timer:
            return
        self._toast_lbl.setText(text[:1].upper() + text[1:])
        self._toast_lbl.adjustSize()
        w = max(140, self._toast_lbl.width() + 32)
        h = max(34, self._toast_lbl.height() + 14)
        self._toast_lbl.resize(w, h)
        cx = max(0, (self.width() - w) // 2)
        cy = max(0, (self.height() - h) // 2)
        self._toast_lbl.move(cx, cy)
        self._toast_lbl.show()
        self._toast_lbl.raise_()
        self._toast_timer.start(SURFACE_TOAST_DURATION_MS)

    def _hide_toast(self) -> None:
        """Hide the toast label, re-dispatching to the GUI thread if needed."""
        from core.thread_safety import is_gui_thread, run_on_gui_thread
        if not is_gui_thread():
            run_on_gui_thread(self._hide_toast)
            return
        if self._toast_lbl:
            self._toast_lbl.hide()

    def video_widget(self) -> _FrameView:
        """Return the video view; the backend attaches the player to its `sink`."""
        return self._video_widget

    def toggle_fullscreen(self) -> None:
        if self._fullscreen is not None:
            self._fullscreen.close()
            return
        self._fullscreen = _FullscreenView(self._video_widget.sink)
        self._fullscreen.closed.connect(self._on_fullscreen_closed)
        self._fullscreen.showFullScreen()
        self._fs_btn.setText("Exit fullscreen")

    def _on_fullscreen_closed(self) -> None:
        self._fullscreen = None
        self._fs_btn.setText("Fullscreen")

    def apply_theme(self, pri: str, pri_dim: str, bg: str, text_dim: str) -> None:
        """Refresh theme colours. Call when theme changes mid-playback."""
        self._pri = pri
        self._pri_dim = pri_dim
        self._bg = bg
        self._text_dim = text_dim
        self._spinner.set_color(QColor(pri))
        self._apply_stylesheet()
        if hasattr(self, "_controls_strip") and self._controls_strip is not None:
            self._controls_strip.apply_theme(pri, pri_dim, bg, text_dim)

    # ------------------------------------------------------------------
    # Controller signal handlers
    # ------------------------------------------------------------------

    def _on_state_changed(self, state: VideoState) -> None:
        """Switch panels, spinner, overlay, close button, and controls strip to match the video state."""
        if state == VideoState.RESOLVING:
            self._spinner.start()
            self._content_stack.setCurrentIndex(0)  # loading panel
            self._status_lbl.setText("RESOLVING…")
            self._close_btn.show()
            if hasattr(self, "_controls_strip"):
                self._controls_strip.hide()
        elif state == VideoState.LOADING:
            self._spinner.start()
            self._content_stack.setCurrentIndex(0)
            self._close_btn.show()
            if hasattr(self, "_controls_strip"):
                self._controls_strip.hide()
        elif state == VideoState.PLAYING:
            self._spinner.stop()
            self._content_stack.setCurrentIndex(1)  # video widget
            self._close_btn.show()
            self._fs_btn.show()
            self._pause_overlay.hide()
            if hasattr(self, "_controls_strip"):
                self._controls_strip.show()
            log.info("[hud_video] embed loaded, player visible")
        elif state == VideoState.PAUSED:
            self._content_stack.setCurrentIndex(1)
            self._pause_overlay.show()
            self._close_btn.show()
            self._fs_btn.show()
            if hasattr(self, "_controls_strip"):
                self._controls_strip.show()
        elif state == VideoState.ENDED:
            self._content_stack.setCurrentIndex(1)
            self._pause_overlay.hide()
            self._close_btn.show()
            if hasattr(self, "_controls_strip"):
                self._controls_strip.show()
        elif state == VideoState.ERROR:
            self._spinner.stop()
            self._content_stack.setCurrentIndex(2)  # error panel
            self._close_btn.show()
            self._fs_btn.hide()
            if self._fullscreen is not None:
                self._fullscreen.close()
            if hasattr(self, "_controls_strip"):
                self._controls_strip.hide()
        elif state == VideoState.IDLE:
            self._spinner.stop()
            self._pause_overlay.hide()
            self._fs_btn.hide()
            if self._fullscreen is not None:
                self._fullscreen.close()
            if hasattr(self, "_controls_strip"):
                self._controls_strip.hide()

    def _on_status_text(self, text: str) -> None:
        """Show the status text in upper case on the status and error labels."""
        self._status_lbl.setText(text.upper())
        self._error_lbl.setText(text.upper())

    # ------------------------------------------------------------------
    # UI build
    # ------------------------------------------------------------------

    def _build_ui(self) -> None:
        # Default palette (overridden by apply_theme)
        """Build the header, loading/video/error stack, controls strip, and overlay labels, then apply styles."""
        self._pri = "#00D4FF"
        self._pri_dim = "#007A9A"
        self._bg = "#000308"
        self._text_dim = "#405060"

        root = QVBoxLayout(self)
        root.setContentsMargins(0, 0, 0, 0)
        root.setSpacing(0)

        # Header bar with title + close button
        header = self._build_header()
        root.addLayout(header)

        # Inner content stack
        self._content_stack = QStackedWidget()
        self._content_stack.addWidget(self._build_loading_panel())   # 0
        self._content_stack.addWidget(self._build_video_panel())     # 1
        self._content_stack.addWidget(self._build_error_panel())     # 2
        self._content_stack.setCurrentIndex(0)
        root.addWidget(self._content_stack, stretch=1)

        # Bottom controls strip (placed strictly below video, avoiding airspace z-order conflicts)
        from core.hud_video.controls import HudVideoControlsStrip
        self._controls_strip = HudVideoControlsStrip(self._controller, self)
        self._controls_strip.hide()
        root.addWidget(self._controls_strip, stretch=0)

        # Mute indicator badge (absolute position over content_stack)
        self._mute_badge = QLabel("MUTED", self)
        self._mute_badge.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._mute_badge.hide()

        # Pause overlay label (absolute position)
        self._pause_overlay = QLabel("Paused", self)
        self._pause_overlay.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._pause_overlay.hide()

        # In-HUD Toast acknowledgement label (absolute position)
        self._toast_lbl = QLabel(self)
        self._toast_lbl.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._toast_lbl.hide()

        self._apply_stylesheet()

    def _build_header(self) -> QHBoxLayout:
        """Build the header row with the title label and close button."""
        row = QHBoxLayout()
        row.setContentsMargins(10, 5, 10, 5)
        row.setSpacing(6)

        self._title_lbl = QLabel("Visual HUD")
        self._title_lbl.setFont(self._tech_font(8, bold=True))

        self._fs_btn = QPushButton("Fullscreen")
        self._fs_btn.setFont(self._tech_font(8))
        self._fs_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        self._fs_btn.setFlat(True)
        self._fs_btn.setToolTip("Fill the screen (Esc or double-click to leave)")
        self._fs_btn.clicked.connect(self.toggle_fullscreen)
        self._fs_btn.hide()

        self._close_btn = QPushButton("Close")
        self._close_btn.setFont(self._tech_font(8))
        self._close_btn.setCursor(Qt.CursorShape.PointingHandCursor)
        self._close_btn.setFlat(True)
        self._close_btn.clicked.connect(self.stop_requested.emit)
        self._close_btn.hide()

        row.addWidget(self._title_lbl)
        row.addStretch()
        row.addWidget(self._fs_btn)
        row.addWidget(self._close_btn)
        return row

    def _build_loading_panel(self) -> QWidget:
        """Build the loading panel with the spinner and status label."""
        w = QWidget()
        v = QVBoxLayout(w)
        v.setAlignment(Qt.AlignmentFlag.AlignCenter)
        v.setSpacing(12)

        self._spinner = _SpinnerWidget()
        self._status_lbl = QLabel("LOADING…")
        self._status_lbl.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._status_lbl.setFont(self._tech_font(9, bold=True))
        self._status_lbl.setWordWrap(True)

        v.addWidget(self._spinner, alignment=Qt.AlignmentFlag.AlignHCenter)
        v.addWidget(self._status_lbl)
        return w

    def _build_video_panel(self) -> QWidget:
        """Create the video view (drawn by ALFRED, so panels and popups stack above it)."""
        self._video_widget = _FrameView()
        self._video_widget.mouseDoubleClickEvent = lambda _e: self.toggle_fullscreen()
        return self._video_widget

    def _build_error_panel(self) -> QWidget:
        """Build the error panel with its message label."""
        w = QWidget()
        v = QVBoxLayout(w)
        v.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._error_lbl = QLabel("ERROR")
        self._error_lbl.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._error_lbl.setFont(self._tech_font(10, bold=True))
        self._error_lbl.setWordWrap(True)
        v.addWidget(self._error_lbl)
        return w

    def _connect_controller(self) -> None:
        """Connect controller state, status text, and toast signals to the surface."""
        self._controller.state_changed.connect(self._on_state_changed)
        self._controller.status_text_changed.connect(self._on_status_text)
        self._controller.toast_requested.connect(self.show_toast)

    def _apply_stylesheet(self) -> None:
        """Apply stylesheets to the surface and its labels/buttons from the current palette."""
        pri = self._pri
        pri_dim = self._pri_dim
        bg = self._bg
        dim = self._text_dim

        self.setStyleSheet(f"""
            HudVideoSurface {{
                background: {bg};
                border: 1px solid {pri_dim};
            }}
        """)
        self._title_lbl.setStyleSheet(
            f"color: {pri}; background: transparent;"
            f" letter-spacing: 2px;"
        )
        for btn in (self._close_btn, self._fs_btn):
            btn.setStyleSheet(f"""
                QPushButton {{
                    color: {dim}; background: transparent; border: none; padding: 2px 8px;
                }}
                QPushButton:hover {{ color: {pri}; }}
            """)
        self._status_lbl.setStyleSheet(
            f"color: {pri}; background: transparent;"
            f" letter-spacing: 1px;"
        )
        self._error_lbl.setStyleSheet(
            f"color: #FF4444; background: transparent;"
            f" letter-spacing: 2px;"
        )
        self._mute_badge.setStyleSheet(f"""
            QLabel {{
                color: {bg}; background: {pri};
                border-radius: 3px; padding: 2px 10px;
                font-size: 8pt; letter-spacing: 2px;
            }}
        """)
        self._pause_overlay.setStyleSheet(f"""
            QLabel {{
                color: {pri}; background: rgba(0,0,0,0.55);
                border-radius: 4px; padding: 4px 14px;
                font-size: 11pt; letter-spacing: 3px;
            }}
        """)
        self._toast_lbl.setStyleSheet(f"""
            QLabel {{
                color: {pri}; background: rgba(0, 0, 0, 0.78);
                border: 1px solid {pri_dim};
                border-radius: 4px; padding: 5px 14px;
                font-size: 9pt; font-weight: bold; letter-spacing: 2px;
            }}
        """)

    @staticmethod
    def _tech_font(size: int, bold: bool = False) -> QFont:
        """Return a monospaced tech font matching HUD style."""
        try:
            from ui import tech_font  # type: ignore[import]
            w = QFont.Weight.Bold if bold else QFont.Weight.Normal
            return tech_font(size, w)
        except Exception:
            f = QFont("Courier New", size)
            if bold:
                f.setBold(True)
            return f

    def _hide_mute_badge(self) -> None:
        """Hide the mute badge, re-dispatching to the GUI thread if needed."""
        from core.thread_safety import is_gui_thread, run_on_gui_thread
        if not is_gui_thread():
            run_on_gui_thread(self._hide_mute_badge)
            return
        if hasattr(self, "_mute_badge") and self._mute_badge:
            self._mute_badge.hide()

    def resizeEvent(self, event) -> None:
        """Reposition the mute badge, pause overlay, and visible toast on resize."""
        super().resizeEvent(event)
        # Keep mute badge top-right and pause overlay centred
        if hasattr(self, "_mute_badge"):
            bw, bh = 80, 22
            self._mute_badge.setGeometry(self.width() - bw - 8, 36, bw, bh)
        if hasattr(self, "_pause_overlay"):
            pw, ph = 160, 36
            self._pause_overlay.setGeometry(
                (self.width() - pw) // 2,
                (self.height() - ph) // 2,
                pw, ph,
            )
        if hasattr(self, "_toast_lbl") and self._toast_lbl.isVisible():
            tw, th = self._toast_lbl.width(), self._toast_lbl.height()
            self._toast_lbl.move(
                max(0, (self.width() - tw) // 2),
                max(0, (self.height() - th) // 2),
            )
