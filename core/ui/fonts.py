"""The interface font for the panels in core/ui, which ui.py imports (so they import it late)."""
from __future__ import annotations


def ui_font(size, weight=None):
    from ui import ui_font as font
    return font(size) if weight is None else font(size, weight)
