"""Linux backend: pactl, wmctrl/xdotool, nmcli, gsettings and notify-send through
alfred.proc. A missing program becomes a spoken sentence; nothing here polls."""
from __future__ import annotations

import os
import re
import signal
import sys
from pathlib import Path

from alfred import paths, proc, store
from alfred.platform import PlatformError
from alfred.platform.base import BasePlatform

_SINK = "@DEFAULT_SINK@"
_MAXIMIZED = "maximized_vert,maximized_horz"
_SCHEME = ["org.gnome.desktop.interface", "color-scheme"]
_BROWSERS = {"chrome": "google-chrome", "google chrome": "google-chrome",
             "chromium": "chromium", "firefox": "firefox", "brave": "brave-browser",
             "edge": "microsoft-edge", "microsoft edge": "microsoft-edge"}
_POWER = {"lock": ["loginctl", "lock-session"], "sleep_display": ["xset", "dpms", "force", "off"],
          "restart": ["systemctl", "reboot"], "shutdown": ["systemctl", "poweroff"]}
_DESKTOP = """[Desktop Entry]
Type=Application
Name=Alfred
Exec=env {root} {python} {main}
Terminal=false
X-GNOME-Autostart-enabled=true
"""


def _do(argv: list[str], failed: str = "") -> str:
    """Run a program that must succeed; its stdout. Missing or failing: a sentence."""
    r = proc.run(argv)
    if r.code == 127:
        raise PlatformError(f"That needs {argv[0]}, which is not installed.")
    if not r.ok:
        raise PlatformError(failed or f"{argv[0]} could not do that.")
    return r.out


def _quoted(text: object) -> str:
    """One argument of a .desktop Exec line: quoted, its special characters escaped."""
    return '"%s"' % re.sub(r'(["`$\\])', r"\\\1", str(text)).replace("%", "%%")


def _ask(argv: list[str]) -> str:
    """Run a query; '' when the program is missing or fails."""
    if not proc.which(argv[0]):
        return ""
    r = proc.run(argv)
    return r.out.strip() if r.ok else ""


def _sink_inputs() -> dict[str, tuple[str, int]]:
    """{app name: (sink-input index, percent)} from `pactl list sink-inputs`."""
    found: dict[str, tuple[str, int]] = {}
    for block in re.split(r"(?m)^Sink Input #", _ask(["pactl", "list", "sink-inputs"]))[1:]:
        name = re.search(r'application\.name = "([^"]+)"', block)
        volume = re.search(r"Volume:.*?(\d+)%", block)
        if name and volume:
            found[name.group(1)] = (block.split(None, 1)[0], int(volume.group(1)))
    return found


class LinuxPlatform(BasePlatform):
    name = "linux"

    @property
    def can_move_windows(self) -> bool:                # type: ignore[override]
        return bool(proc.which("wmctrl"))

    # ---- apps and windows ----
    def frontmost(self) -> tuple[str, str]:
        title = _ask(["xdotool", "getactivewindow", "getwindowname"])
        app = _ask(["xdotool", "getactivewindow", "getwindowclassname"]) if title else ""
        return (app, title)

    def open_app(self, name: str) -> str:
        for candidate in (name, name.lower().replace(" ", "-"), name.lower().replace(" ", "")):
            if proc.which(candidate) and proc.spawn([candidate]):
                return name
        if proc.which("gtk-launch") and proc.run(["gtk-launch", "--", name.lower()]).ok:
            return name
        raise PlatformError(f"I could not find {name}.")

    def open_url(self, url: str, browser: str = "") -> None:
        url, exe = url.strip(), _BROWSERS.get(browser.strip().lower())
        # A real scheme only: a leading dash is a browser option, a bare path or file: URL
        # is handed to whatever program opens that file.
        if not re.match(r"(?!file:)[a-z][a-z0-9+.-]+:", url, re.I):
            raise PlatformError("That is not a web address.")
        if not (exe and proc.which(exe) and proc.spawn([exe, url])):
            super().open_url(url)

    def default_browser(self) -> str:
        entry = _ask(["xdg-settings", "get", "default-web-browser"])
        return entry.removesuffix(".desktop").replace("-", " ").title()

    def running_apps(self) -> list[str]:
        return sorted({w["app"] for w in self.windows() if w["app"]})

    def quit_app(self, name: str) -> None:
        # pkill reads its pattern as a regex: unescaped, ".*" would end every program.
        _do(["pkill", "-i", "-x", "--", re.escape(name)], f"{name} is not running.")

    def kill_process(self, pid: int) -> None:
        try:
            if int(pid) <= 1:                          # 0 and -1 mean "every process" to kill()
                raise ProcessLookupError(pid)
            os.kill(int(pid), signal.SIGKILL)
        except OSError as e:
            raise PlatformError("I could not stop that process.") from e

    def windows(self) -> list[dict]:
        rows = []
        # wmctrl -lxG: id desktop x y w h class host title
        for line in _ask(["wmctrl", "-lxG"]).splitlines():
            part = line.split(None, 8)
            # -1: docks and the desktop itself; a class with a space in it shifts the columns
            if len(part) < 8 or part[1] == "-1" or not all(re.fullmatch(r"-?\d+", n)
                                                           for n in part[2:6]):
                continue
            x, y, w, h = (int(n) for n in part[2:6])
            rows.append({"app": part[6].split(".")[-1], "title": part[8] if len(part) > 8 else "",
                         "x": x, "y": y, "w": w, "h": h, "id": part[0]})
        return rows

    def move_window(self, window_id: object, x: int, y: int, w: int, h: int) -> None:
        wid = str(window_id)
        _do(["wmctrl", "-i", "-r", wid, "-b", f"remove,{_MAXIMIZED}"])   # else -e is ignored
        _do(["wmctrl", "-i", "-r", wid, "-e", f"0,{int(x)},{int(y)},{int(w)},{int(h)}"])

    def window_state(self, window_id: object, state: str) -> None:
        wid = str(window_id)
        argv = {"minimize": ["xdotool", "windowminimize", wid],
                "maximize": ["wmctrl", "-i", "-r", wid, "-b", f"add,{_MAXIMIZED}"],
                "restore": ["wmctrl", "-i", "-r", wid, "-b", f"remove,{_MAXIMIZED},fullscreen"],
                "fullscreen": ["wmctrl", "-i", "-r", wid, "-b", "add,fullscreen"],
                "close": ["wmctrl", "-i", "-c", wid]}.get(state)
        if not argv:
            raise PlatformError()
        _do(argv)

    def focus_window(self, title: str) -> bool:
        return bool(proc.which("wmctrl")) and proc.run(["wmctrl", "-a", title]).ok

    # ---- sound ----
    def get_volume(self) -> int | None:
        m = re.search(r"(\d+)%", _ask(["pactl", "get-sink-volume", _SINK]))
        return max(0, min(100, int(m.group(1)))) if m else None

    def set_volume(self, percent: int) -> None:
        _do(["pactl", "set-sink-volume", _SINK, f"{max(0, min(100, int(percent)))}%"])

    def set_output_muted(self, muted: bool) -> None:
        _do(["pactl", "set-sink-mute", _SINK, "1" if muted else "0"])

    def media_volumes(self) -> dict[str, int]:
        return {app: percent for app, (_, percent) in _sink_inputs().items()}

    def set_media_volume(self, app: str, percent: int) -> None:
        hit = [index for name, (index, _) in _sink_inputs().items() if name.lower() == app.lower()]
        if not hit:
            raise PlatformError(f"{app} is not playing anything.")
        _do(["pactl", "set-sink-input-volume", hit[0], f"{max(0, min(100, int(percent)))}%"])

    # ---- system ----
    def power(self, action: str) -> None:
        if action not in _POWER:
            raise PlatformError()
        _do(_POWER[action])

    def toggle(self, what: str) -> str:
        if what == "wifi":
            new = "off" if _do(["nmcli", "radio", "wifi"]).strip() == "enabled" else "on"
            _do(["nmcli", "radio", "wifi", new], "I could not switch Wi-Fi.")
            return new
        if what != "dark_mode":
            raise PlatformError()
        dark = "dark" in _do(["gsettings", "get", *_SCHEME])
        _do(["gsettings", "set", *_SCHEME, "default" if dark else "prefer-dark"])
        return "off" if dark else "on"

    def brightness(self, delta: int) -> None:
        step = f"{abs(int(delta))}%{'+' if delta >= 0 else '-'}"
        _do(["brightnessctl", "set", step], "I could not change the brightness.")

    def set_wallpaper(self, path: str) -> None:
        if not Path(path).expanduser().is_file():      # gsettings accepts a missing file
            raise PlatformError("I could not find that picture.")
        uri = Path(path).expanduser().resolve().as_uri()
        for key in ("picture-uri", "picture-uri-dark"):
            _do(["gsettings", "set", "org.gnome.desktop.background", key, uri])

    def notify(self, title: str, text: str) -> None:
        _do(["notify-send", "--app-name=Alfred", "--", title, text])

    # ---- app integration ----
    def _autostart_file(self) -> Path:
        return Path.home() / ".config" / "autostart" / "alfred.desktop"

    def set_autostart(self, enabled: bool) -> None:
        entry = self._autostart_file()
        try:
            if enabled:
                entry.parent.mkdir(parents=True, exist_ok=True)
                # A login session has no shell profile: carry the data folder along.
                store.atomic_write_text(entry, _DESKTOP.format(
                    root=_quoted(f"ALFRED_ROOT={paths.data_root()}"),
                    python=_quoted(sys.executable), main=_quoted(paths.code_root() / "main.py")))
            else:
                entry.unlink(missing_ok=True)
            entry.with_name("jarvis.desktop").unlink(missing_ok=True)   # the legacy entry
        except OSError as e:
            raise PlatformError("I could not change the startup setting.") from e

    def autostart_enabled(self) -> bool:
        return self._autostart_file().exists()

    def permissions(self) -> dict[str, bool]:
        # No per-app permission prompts on a Linux desktop session.
        return {"accessibility": True, "automation": True, "microphone": True, "camera": True}
