"""BasePlatform: a safe default for every Platform method. Queries answer with the
neutral value, actions raise PlatformError. The OS modules subclass it."""
from __future__ import annotations

import sys
import threading
from pathlib import Path
from typing import Any, Callable

from alfred import proc
from alfred.platform import PlatformError

_OPENER = {"darwin": "open", "win32": "explorer"}       # anything else: xdg-open


class BasePlatform:
    name = "null"
    can_move_windows = False
    page: object | None = None
    ax: object | None = None

    # ---- apps and windows ----
    def frontmost(self) -> tuple[str, str]:
        return ("", "")

    def on_frontmost_changed(self, fn: Callable[[str, str], None]) -> Callable[[], None]:
        return lambda: None

    def open_app(self, name: str) -> str: raise PlatformError()

    def open_url(self, url: str, browser: str = "") -> None:
        import webbrowser
        if not webbrowser.open(url):
            raise PlatformError("I could not open the browser.")

    def open_path(self, path: str) -> None:
        self._launch([_OPENER.get(sys.platform, "xdg-open"), str(path)])

    def reveal(self, path: str) -> None:
        if sys.platform == "darwin":
            self._launch(["open", "-R", str(path)])
        elif sys.platform == "win32":
            self._launch(["explorer", f"/select,{path}"])
        else:
            self._launch(["xdg-open", str(Path(path).parent)])

    def _launch(self, argv: list[str]) -> None:
        if not proc.spawn(argv):
            raise PlatformError("I could not open that.")

    def default_browser(self) -> str:
        return ""

    def running_apps(self) -> list[str]:
        return []

    def quit_app(self, name: str) -> None: raise PlatformError()
    def kill_process(self, pid: int) -> None: raise PlatformError()

    def windows(self) -> list[dict]:
        return []

    def move_window(self, window_id: object, x: int, y: int, w: int, h: int) -> None:
        raise PlatformError()
    def window_state(self, window_id: object, state: str) -> None: raise PlatformError()

    def focus_window(self, title: str) -> bool:
        return False

    def screen_size(self) -> tuple[int, int]:
        try:
            w, h = self._gui("size")
            return (int(w), int(h))
        except PlatformError:      # a query: no display means "unknown", not an error
            return (0, 0)

    # ---- sound ----
    def get_volume(self) -> int | None:
        return None

    def set_volume(self, percent: int) -> None: raise PlatformError()
    def set_output_muted(self, muted: bool) -> None: raise PlatformError()

    def mic_muted(self) -> bool | None:
        return None

    def media_volumes(self) -> dict[str, int]:
        return {}

    def set_media_volume(self, app: str, percent: int) -> None: raise PlatformError()

    # ---- input ----
    def _gui(self, fn: str, *args: Any, **kw: Any) -> Any:
        """One pyautogui call; a missing display or permission becomes a sentence."""
        try:
            import pyautogui
            return getattr(pyautogui, fn)(*args, **kw)
        except Exception as e:
            raise PlatformError("I could not control the keyboard or mouse.") from e

    def paste_text(self, text: str) -> None:
        try:
            import pyperclip
            old = pyperclip.paste()
            pyperclip.copy(text)
        except Exception as e:
            raise PlatformError("I could not reach the clipboard.") from e
        self.hotkey("mod", "v")
        # The app reads the clipboard a moment after the keystroke; restore after that.
        restore = threading.Timer(0.5, lambda: pyperclip.copy(old))
        restore.daemon = True
        restore.start()

    def hotkey(self, *keys: str) -> None:
        mod = "command" if sys.platform == "darwin" else "ctrl"
        self._gui("hotkey", *[mod if k == "mod" else k for k in keys])

    def press(self, key: str) -> None:
        self._gui("press", key)

    def click(self, x: int, y: int, button: str = "left", count: int = 1) -> None:
        self._gui("click", x=x, y=y, button=button, clicks=count)

    def scroll(self, amount: int, horizontal: bool = False) -> None:
        self._gui("hscroll" if horizontal else "scroll", amount)

    # ---- system ----
    def power(self, action: str) -> None: raise PlatformError()
    def toggle(self, what: str) -> str: raise PlatformError()
    def brightness(self, delta: int) -> None: raise PlatformError()
    def set_wallpaper(self, path: str) -> None: raise PlatformError()
    def notify(self, title: str, text: str) -> None: raise PlatformError()

    def trash(self, path: str) -> None:
        try:
            import send2trash
            send2trash.send2trash(str(path))
        except Exception as e:
            raise PlatformError("I could not move that to the Trash.") from e

    # ---- app integration ----
    def register_hotkey(self, combo: str, fn: Callable[[bool], None]) -> Callable[[], None]:
        if combo:
            raise PlatformError("Global hotkeys are not supported on this system.")
        return lambda: None

    def set_autostart(self, enabled: bool) -> None: raise PlatformError()

    def autostart_enabled(self) -> bool:
        return False

    def frost(self, window_handle: int, enabled: bool) -> bool:
        return False

    def set_app_icon(self, png_path: str) -> bool:
        return False

    def permissions(self) -> dict[str, bool]:
        return {}
