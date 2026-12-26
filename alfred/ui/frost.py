"""Translucent window + native blur, with Qt-painted grey tints on top.

The blur itself is the platform's job (platform.frost); this module owns the Qt side: the
translucency attribute, the tints, and the solid fallback when blur is off or fails."""
from __future__ import annotations

from typing import Any

from PyQt6.QtCore import Qt
from PyQt6.QtGui import QGuiApplication
from PyQt6.QtWidgets import QWidget

from alfred import log
from alfred.ui import theme

_log = log.get("ui.frost")

# objectName -> (palette key, tint alpha over the blur)
TINTS: dict[str, tuple[str, float]] = {
    "alfredCentral": ("bg", 0.45), "alfredHeader": ("bg", 0.25), "alfredFooter": ("bg", 0.25),
    "alfredPanel": ("panel", 0.40), "alfredInput": ("panel2", 0.55),
}


def prepare(window: QWidget) -> None:
    """Must run before anything creates the native window: without the alpha channel from
    the start the blur never shows and text ghosts."""
    window.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground, True)


def css(frosted: bool) -> str:
    """QSS for the tinted surfaces: rgba tints over the blur, or solid colours without it."""
    p = theme.PALETTE
    fill = {name: theme.rgba(key, alpha) if frosted else p[key]
            for name, (key, alpha) in TINTS.items()}
    return f"""
QWidget#alfredCentral {{ background: {fill['alfredCentral']}; }}
QWidget#alfredHeader {{ background: {fill['alfredHeader']};
    border-bottom: 1px solid {p['border']}; }}
QWidget#alfredFooter {{ background: {fill['alfredFooter']};
    border-top: 1px solid {p['border']}; }}
QWidget#alfredPanel {{ background: {fill['alfredPanel']};
    border: 1px solid {p['border_a']}; border-radius: 14px; }}
QFrame#alfredInput {{ background: {fill['alfredInput']};
    border: 1px solid {p['border_a']}; border-radius: 16px; }}
"""


def _native_ok() -> bool:
    """The offscreen/minimal Qt platforms hand out a winId that is no native view; giving it
    to the OS blur call crashes the process."""
    return QGuiApplication.platformName() not in ("offscreen", "minimal", "")


def apply(window: QWidget, platform: Any, enabled: bool) -> bool:
    """Blur the window and tint it; solid when disabled or when the blur fails. Call from
    every showEvent: Qt's show resets the native blur. Returns whether the blur is on."""
    ok = False
    if _native_ok() and (enabled or window.property("frosted")):
        try:
            ok = bool(platform.frost(int(window.winId()), bool(enabled))) and bool(enabled)
        except Exception:
            _log.exception("frost failed; using the solid background")
    window.setProperty("frosted", ok)
    sheet = theme.stylesheet() + css(ok)
    if window.styleSheet() != sheet:
        window.setStyleSheet(sheet)
    window.update()
    return ok
