"""The operating-system seam: the Platform Protocol and the process-wide instance."""
from __future__ import annotations

import sys
import threading
from typing import Callable, Protocol

from alfred import AlfredError, log

_MODULES = {"darwin": ("mac", "MacPlatform"), "win32": ("windows", "WindowsPlatform"),
            "linux": ("linux", "LinuxPlatform")}
_lock = threading.Lock()
_instance: "Platform | None" = None


class PlatformError(AlfredError):
    """Speakable. Default text: 'That is not supported on this system.'"""
    def __init__(self, text: str = "That is not supported on this system.") -> None:
        super().__init__(text)


class Platform(Protocol):
    name: str                                            # "mac" | "windows" | "linux" | "null"
    # apps and windows
    def frontmost(self) -> tuple[str, str]: ...  # (app name, window title); ("", "") unknown
    def on_frontmost_changed(self, fn: Callable[[str, str], None]) -> Callable[[], None]: ...
    def open_app(self, name: str) -> str: ...            # returns the name actually opened
    def open_url(self, url: str, browser: str = "") -> None: ...
    def open_path(self, path: str) -> None: ...
    def reveal(self, path: str) -> None: ...
    def default_browser(self) -> str: ...
    def running_apps(self) -> list[str]: ...
    def quit_app(self, name: str) -> None: ...
    def kill_process(self, pid: int) -> None: ...
    def windows(self) -> list[dict]: ...                 # {"app","title","x","y","w","h","id"}
    def move_window(self, window_id: object, x: int, y: int, w: int, h: int) -> None: ...
    # minimize|maximize|restore|close|fullscreen
    def window_state(self, window_id: object, state: str) -> None: ...
    def focus_window(self, title: str) -> bool: ...
    def screen_size(self) -> tuple[int, int]: ...
    can_move_windows: bool
    # sound
    def get_volume(self) -> int | None: ...              # 0..100
    def set_volume(self, percent: int) -> None: ...
    def set_output_muted(self, muted: bool) -> None: ...
    def mic_muted(self) -> bool | None: ...              # OS input mute, no subprocess
    def media_volumes(self) -> dict[str, int]: ...       # {"Spotify": 80}; only running players
    def set_media_volume(self, app: str, percent: int) -> None: ...
    # input
    # clipboard paste into the focused app, clipboard restored
    def paste_text(self, text: str) -> None: ...
    # "mod","shift","3"; "mod" is cmd on macOS, ctrl elsewhere
    def hotkey(self, *keys: str) -> None: ...
    def press(self, key: str) -> None: ...
    def click(self, x: int, y: int, button: str = "left", count: int = 1) -> None: ...
    def scroll(self, amount: int, horizontal: bool = False) -> None: ...
    # system
    def power(self, action: str) -> None: ...            # lock | sleep_display | restart | shutdown
    def toggle(self, what: str) -> str: ...              # wifi | dark_mode -> "on" | "off"
    def brightness(self, delta: int) -> None: ...
    def set_wallpaper(self, path: str) -> None: ...
    def notify(self, title: str, text: str) -> None: ...
    def trash(self, path: str) -> None: ...
    # app integration
    def register_hotkey(self, combo: str, fn: Callable[[bool], None]) -> Callable[[], None]: ...
        # fn(True) on press, fn(False) on release; returns unregister. "" combo = no-op.
    def set_autostart(self, enabled: bool) -> None: ...
    def autostart_enabled(self) -> bool: ...
    # native blur; False if unsupported
    def frost(self, window_handle: int, enabled: bool) -> bool: ...
    def set_app_icon(self, png_path: str) -> bool: ...
    # {"accessibility":..,"automation":..,"microphone":..,"camera":..}
    def permissions(self) -> dict[str, bool]: ...
    # macOS automation drivers; None on other systems
    page: object | None                                  # alfred.platform.mac_page module
    ax: object | None                                    # alfred.platform.mac_ax module


def get_platform() -> Platform:
    """Process-wide instance. darwin -> platform.mac.MacPlatform, win32 ->
    platform.windows.WindowsPlatform, linux -> platform.linux.LinuxPlatform; when the
    module is missing, its import fails or its constructor raises ->
    base.BasePlatform (a missing module is silent, any other failure is logged).
    Lazy import."""
    global _instance
    with _lock:
        if _instance is None:
            _instance = _make()
        return _instance


def set_platform(p: Platform | None) -> None:
    """Install an instance (tests, boot); None forgets it so the next get builds anew."""
    global _instance
    with _lock:
        _instance = p


def _make() -> Platform:
    import importlib
    from alfred.platform.base import BasePlatform
    module, cls = _MODULES.get(sys.platform, ("", ""))
    if module:
        try:
            return getattr(importlib.import_module(f"alfred.platform.{module}"), cls)()
        except ModuleNotFoundError as e:
            if e.name != f"alfred.platform.{module}":   # the backend exists; a dependency does not
                log.get(__name__).exception("platform backend %s failed to load", module)
        except Exception:
            log.get(__name__).exception("platform backend %s failed to load", module)
    return BasePlatform()
