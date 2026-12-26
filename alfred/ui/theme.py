"""The one palette (grey scale, no hue), the one font family and the shared stylesheet."""
from __future__ import annotations

from PyQt6.QtGui import QColor, QFont

PALETTE: dict[str, str] = {
    "bg": "#0b0b0b", "panel": "#121212", "panel2": "#181818",
    "panel_bg": "rgba(18, 18, 18, 0.97)",
    "border": "#232323", "border_a": "#333333", "border_b": "#5a5a5a",
    "pri": "#d6d6d6", "pri_dim": "#8c8c8c", "pri_gho": "#1e1e1e",
    "text": "#e8e8e8", "text_med": "#a6a6a6", "text_dim": "#6e6e6e", "text_bright": "#ffffff",
    "white": "#f5f5f5", "dark": "#030303", "bar_bg": "#161616",
    "acc": "#ffffff", "acc2": "#b3b3b3", "green": "#e6e6e6", "green_d": "#7a7a7a",
    "red": "#bdbdbd", "muted": "#666666", "muted_c": "#bdbdbd",
}
SMALL, BODY, LARGE = 8.5, 10.0, 13.0
FAMILY = ""          # set by alfred.ui.app once the bundled font is loaded; "" = system font


def font(size_pt: float, weight: int = 400) -> QFont:
    """The UI font, snapped to the nearest of the three sizes in use."""
    f = QFont(FAMILY) if FAMILY else QFont()
    f.setPointSizeF(min((SMALL, BODY, LARGE), key=lambda s: abs(s - size_pt)))
    f.setWeight(QFont.Weight(max(100, min(900, int(weight)))))
    return f


def color(name: str, alpha: float = 1.0) -> QColor:
    """A palette colour by key (panel_bg carries its own alpha, scaled by alpha)."""
    value = PALETTE[name]
    if value.startswith("rgba"):
        r, g, b, a = (float(x) for x in value[5:-1].split(","))
        c = QColor(int(r), int(g), int(b))
        alpha *= a
    else:
        c = QColor(value)
    c.setAlphaF(max(0.0, min(1.0, alpha)))
    return c


def rgba(name: str, alpha: float) -> str:
    """The colour as a QSS rgba() value."""
    c = color(name, alpha)
    return f"rgba({c.red()},{c.green()},{c.blue()},{c.alpha()})"


def stylesheet() -> str:
    """Shared QSS: ghost buttons, the solid primary button, line edits, scroll bars."""
    p = PALETTE
    return f"""
QLabel {{ color: {p['text']}; background: transparent; }}
QPushButton {{ background: transparent; color: {p['text_med']}; border: none;
    border-radius: 10px; padding: 0 10px; min-height: 28px; }}
QPushButton:hover {{ background: {p['panel2']}; color: {p['text_bright']}; }}
QPushButton:pressed {{ background: {p['pri_gho']}; }}
QPushButton:checked {{ background: {p['pri_gho']}; color: {p['pri']}; }}
QPushButton:disabled {{ color: {p['text_dim']}; }}
QPushButton#primary {{ background: {p['pri']}; color: {p['dark']}; }}
QPushButton#primary:hover {{ background: {p['white']}; color: {p['dark']}; }}
QLineEdit {{ background: transparent; color: {p['text']}; border: none;
    selection-background-color: {p['border_b']}; selection-color: {p['text_bright']}; }}
QToolTip, QMenu {{ background: {p['panel']}; color: {p['text']};
    border: 1px solid {p['border_a']}; }}
QScrollBar:vertical {{ background: transparent; width: 8px; margin: 0; }}
QScrollBar:horizontal {{ background: transparent; height: 8px; margin: 0; }}
QScrollBar::handle {{ background: {p['border_a']}; border-radius: 4px; min-height: 24px;
    min-width: 24px; }}
QScrollBar::handle:hover {{ background: {p['border_b']}; }}
QScrollBar::add-line, QScrollBar::sub-line, QScrollBar::add-page, QScrollBar::sub-page {{
    background: transparent; border: none; width: 0; height: 0; }}
"""
