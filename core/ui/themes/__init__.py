"""
ALFRED-MK-IX Thematic UI Skins.
Provides structured theme schema, in-memory registry, unified apply path,
and ThemeChrome contextual string accessors.
"""
from __future__ import annotations

from core.ui.themes.schema import (
    ChromeDefinition,
    IdentityDefinition,
    PaletteDefinition,
    SpeechFlavour,
    SubjectValueMode,
    ThemeDefinition,
    ThreatLevels,
)
from core.ui.themes.registry import ThemeRegistry
from core.ui.themes.catalog import (
    ALL_THEMES,
    DEFAULT_BATCAVE,
    BANE_MODE,
    BATMAN_BEYOND,
    JOKER,
    RIDDLER,
    MR_FREEZE,
    TWO_FACE,
    CATWOMAN,
    ARKHAM,
    WATCHTOWER,
)
from core.ui.themes.apply import ThemeChrome, apply_theme


def get_theme(id_or_hex: str) -> ThemeDefinition:
    """Convenience getter for ThemeRegistry.instance().get(id_or_hex)."""
    return ThemeRegistry.instance().get(id_or_hex)


def rgba(hex_col: str, alpha: float) -> str:
    """A palette hex as CSS rgba() at the given opacity (0-1), for tints in stylesheets."""
    h = hex_col.lstrip("#")
    return f"rgba({int(h[0:2], 16)}, {int(h[2:4], 16)}, {int(h[4:6], 16)}, {alpha})"


def list_themes() -> list[ThemeDefinition]:
    """Convenience getter for ThemeRegistry.instance().list_themes()."""
    return ThemeRegistry.instance().list_themes()


__all__ = [
    "rgba",
    "SubjectValueMode",
    "PaletteDefinition",
    "ThreatLevels",
    "IdentityDefinition",
    "ChromeDefinition",
    "SpeechFlavour",
    "ThemeDefinition",
    "ThemeRegistry",
    "ALL_THEMES",
    "DEFAULT_BATCAVE",
    "BANE_MODE",
    "BATMAN_BEYOND",
    "JOKER",
    "RIDDLER",
    "MR_FREEZE",
    "TWO_FACE",
    "CATWOMAN",
    "ARKHAM",
    "WATCHTOWER",
    "ThemeChrome",
    "apply_theme",
    "get_theme",
    "list_themes",
]
