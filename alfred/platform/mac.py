"""macOS backend. Native calls (AppKit, CoreAudio, Carbon) where one exists, so nothing
polls and nothing spawns while idle; osascript only for an action the user asked for.
User text never goes into a script: it travels as argv."""
from __future__ import annotations

import ctypes
import os
import re
import sys
from pathlib import Path
from typing import Any, Callable

from alfred import log, paths, proc, store
from alfred.platform import PlatformError
from alfred.platform.base import BasePlatform

_log = log.get(__name__)

LABEL = "com.alfred.assistant"
_FRAMEWORKS = "/System/Library/Frameworks/"
_COREAUDIO = _FRAMEWORKS + "CoreAudio.framework/CoreAudio"
_COREGRAPHICS = _FRAMEWORKS + "CoreGraphics.framework/CoreGraphics"
_CORESERVICES = _FRAMEWORKS + "CoreServices.framework/CoreServices"
_APPSERVICES = _FRAMEWORKS + "ApplicationServices.framework/ApplicationServices"
_CARBON = _FRAMEWORKS + "Carbon.framework/Carbon"
_AVFOUNDATION = _FRAMEWORKS + "AVFoundation.framework"
_LOGIN = "/System/Library/PrivateFrameworks/login.framework/Versions/Current/login"

# Spoken name -> the name `open -a` knows. Exact match only: "code" must not catch "Xcode".
_ALIASES = {
    "zoom": "zoom.us", "vscode": "Visual Studio Code", "code": "Visual Studio Code",
    "vs code": "Visual Studio Code", "settings": "System Settings",
    "system preferences": "System Settings", "task manager": "Activity Monitor",
    "chrome": "Google Chrome", "edge": "Microsoft Edge", "brave": "Brave Browser",
    "teams": "Microsoft Teams", "word": "Microsoft Word", "excel": "Microsoft Excel",
    "powerpoint": "Microsoft PowerPoint", "file explorer": "Finder", "explorer": "Finder",
    "notepad": "TextEdit", "cmd": "Terminal", "powershell": "Terminal",
}

# Only these two expose a scriptable volume. The names are constants, never user text.
_PLAYERS = ("Spotify", "Music")
_PLAYER_GET = {p: f'tell application "{p}" to get sound volume' for p in _PLAYERS}
_PLAYER_SET = {p: f'on run argv\ntell application "{p}" to set sound volume to '
                  '(item 1 of argv as integer)\nend run' for p in _PLAYERS}

_GET_VOLUME = "output volume of (get volume settings)"
_SET_VOLUME = "on run argv\nset volume output volume (item 1 of argv as integer)\nend run"
_SET_MUTED = 'on run argv\nset volume output muted ((item 1 of argv) is "true")\nend run'
_NOTIFY = "on run argv\ndisplay notification (item 2 of argv) with title (item 1 of argv)\nend run"
_DARK = ('tell application "System Events" to tell appearance preferences\n'
         "set dark mode to not dark mode\nreturn dark mode\nend tell")
_KEY = ('on run argv\ntell application "System Events"\nrepeat (item 2 of argv as integer) times\n'
        "key code (item 1 of argv as integer)\nend repeat\nend tell\nend run")
_LOCK_KEYS = 'tell application "System Events" to keystroke "q" using {control down, command down}'
_POWER = {"restart": 'tell application "System Events" to restart',
          "shutdown": 'tell application "System Events" to shut down'}

_MODIFIERS = {"cmd": 0x100, "command": 0x100, "meta": 0x100, "mod": 0x100, "super": 0x100,
              "shift": 0x200, "alt": 0x800, "option": 0x800, "opt": 0x800,
              "ctrl": 0x1000, "control": 0x1000}
# Carbon virtual key codes (ANSI layout).
_KEYCODES = {**dict(zip("asdfhgzxcv", range(10))), **dict(zip("qweryt", range(12, 18))),
             **dict(zip("123465", range(18, 24))), "b": 11, "9": 25, "7": 26, "8": 28, "0": 29,
             "o": 31, "u": 32, "i": 34, "p": 35, "l": 37, "j": 38, "k": 40, "n": 45, "m": 46,
             "return": 36, "enter": 36, "tab": 48, "space": 49, "escape": 53, "esc": 53,
             "f1": 122, "f2": 120, "f3": 99, "f4": 118, "f5": 96, "f6": 97, "f7": 98,
             "f8": 100, "f9": 101, "f10": 109, "f11": 103, "f12": 111}


class _HotKeyID(ctypes.Structure):       # Carbon EventHotKeyID, passed by value
    _fields_ = [("signature", ctypes.c_uint32), ("id", ctypes.c_uint32)]


def _mod(name: str) -> Any:
    """A pyobjc module, imported on first use. Tests replace this function."""
    import importlib
    try:
        return importlib.import_module(name)
    except ImportError as e:
        raise PlatformError("The macOS support libraries are not installed.") from e


def _cdll(path: str) -> Any:
    """A system framework through ctypes. Tests replace this function."""
    return ctypes.CDLL(path)


def _process_names() -> set[str]:
    import psutil
    return {p.info["name"] for p in psutil.process_iter(["name"]) if p.info.get("name")}


def _optional(name: str) -> object | None:
    import importlib
    try:
        return importlib.import_module(f"alfred.platform.{name}")
    except Exception:           # a driver that cannot load must not take the platform down
        return None


def _fourcc(code: bytes) -> int:
    return int.from_bytes(code, "big")


def _osa(script: str, *args: str, fail: str) -> str:
    r = proc.osascript(script, *args)
    if r.ok:
        return r.out.strip()
    if "-1743" in r.err or "not allowed" in r.err.lower():
        raise PlatformError("macOS has not allowed me to control that. "
                            "Check Privacy and Security in System Settings.")
    raise PlatformError(fail)


def _run(argv: list[str], fail: str) -> str:
    r = proc.run(argv)
    if not r.ok:
        raise PlatformError(fail)
    return r.out


class MacPlatform(BasePlatform):
    name = "mac"

    def __init__(self) -> None:
        self.page = _optional("mac_page")
        self.ax = _optional("mac_ax")
        self.can_move_windows = hasattr(self.ax, "move_window")
        self._hotkeys: dict[int, tuple] = {}     # keeps the C callbacks alive
        self._hotkey_seq = 0

    # ---- apps and windows ----
    def _workspace(self) -> Any:
        return _mod("AppKit").NSWorkspace.sharedWorkspace()

    def _title(self, pid: int) -> str:
        """Front window title of a process; needs Screen Recording, else ''."""
        try:
            q = _mod("Quartz")
            for w in q.CGWindowListCopyWindowInfo(
                    q.kCGWindowListOptionOnScreenOnly | q.kCGWindowListExcludeDesktopElements, 0):
                if w.get("kCGWindowOwnerPID") == pid and w.get("kCGWindowLayer", 0) == 0:
                    return str(w.get("kCGWindowName") or "")
        except Exception:
            pass
        return ""

    def frontmost(self) -> tuple[str, str]:
        try:
            app = self._workspace().frontmostApplication()
            return (str(app.localizedName() or ""), self._title(app.processIdentifier()))
        except Exception:
            return ("", "")

    def on_frontmost_changed(self, fn: Callable[[str, str], None]) -> Callable[[], None]:
        try:
            center = self._workspace().notificationCenter()
        except Exception:
            return lambda: None

        def changed(note: Any) -> None:
            try:
                app = note.userInfo()["NSWorkspaceApplicationKey"]
                fn(str(app.localizedName() or ""), self._title(app.processIdentifier()))
            except Exception:       # never let a listener error unwind into AppKit
                _log.exception("frontmost listener failed")

        token = center.addObserverForName_object_queue_usingBlock_(
            "NSWorkspaceDidActivateApplicationNotification", None, None, changed)
        return lambda: center.removeObserver_(token)

    def open_app(self, name: str) -> str:
        want = _ALIASES.get(name.strip().lower(), name.strip())
        # A dash would be read as an option, a slash as a path to any bundle on disk.
        if not want or want.startswith("-") or "/" in want:
            raise PlatformError("I did not catch which app to open.")
        if proc.run(["open", "-a", want]).ok:
            return want
        found = proc.run(["mdfind", "-name", want], timeout=5.0).out.splitlines()
        apps = sorted((p for p in found
                       if p.endswith(".app") and want.lower() in Path(p).stem.lower()),
                      key=lambda p: (len(Path(p).name), len(p)))
        if apps and proc.run(["open", apps[0]]).ok:
            return Path(apps[0]).stem
        raise PlatformError(f"I could not find an app called {name.strip()}.")

    def open_url(self, url: str, browser: str = "") -> None:
        url, browser = url.strip(), browser.strip()
        # `open` runs a bare path or a file: URL as a document (a .command file executes),
        # so only a real scheme passes; a leading dash would be read as an option.
        if not re.match(r"(?!file:)[a-z][a-z0-9+.-]+:", url, re.I):
            raise PlatformError("That is not a web address.")
        if browser:
            app = _ALIASES.get(browser.lower(), browser)
            _run(["open", "-a", app, url], f"I could not open {browser}.")
        else:
            _run(["open", url], "I could not open the browser.")

    def default_browser(self) -> str:
        try:
            url = _mod("Foundation").NSURL.URLWithString_("https://example.com")
            return Path(str(self._workspace().URLForApplicationToOpenURL_(url).path())).stem
        except Exception:
            return ""

    def _apps(self) -> list[Any]:
        return [a for a in self._workspace().runningApplications() if a.activationPolicy() == 0]

    def _running(self, name: str) -> Any:
        want = {name.strip().lower(), _ALIASES.get(name.strip().lower(), "").lower()} - {""}
        return next((a for a in self._apps()
                     if str(a.localizedName() or "").lower() in want), None)

    def running_apps(self) -> list[str]:
        try:
            return [str(a.localizedName()) for a in self._apps() if a.localizedName()]
        except Exception:
            return []

    def quit_app(self, name: str) -> None:
        # Native, because `tell application X to quit` launches X when it is not running.
        app = self._running(name)
        if app is None:
            raise PlatformError(f"{name.strip()} is not running.")
        if not app.terminate():
            raise PlatformError(f"I could not quit {name.strip()}.")

    def kill_process(self, pid: int) -> None:
        import signal
        pid = int(pid)
        if pid <= 1 or pid == os.getpid():      # 0 and -1 would signal whole process groups
            raise PlatformError("I will not stop that process.")
        try:
            os.kill(pid, signal.SIGTERM)
        except OSError as e:
            raise PlatformError(f"I could not stop process {pid}.") from e

    def _ax(self, fn: str, *args: Any) -> Any:
        if self.ax is None or not hasattr(self.ax, fn):
            raise PlatformError()
        try:
            return getattr(self.ax, fn)(*args)
        except PlatformError:
            raise
        except Exception as e:
            raise PlatformError(str(e) or "I could not control that window.") from e

    def windows(self) -> list[dict]:
        try:
            return list(self._ax("list_windows"))
        except PlatformError:
            return []

    def move_window(self, window_id: object, x: int, y: int, w: int, h: int) -> None:
        self._ax("move_window", window_id, x, y, w, h)

    def window_state(self, window_id: object, state: str) -> None:
        self._ax("set_window_state", window_id, state)

    def focus_window(self, title: str) -> bool:
        want = title.strip().lower()
        if not want:
            return False
        hit = next((w for w in self.windows()
                    if want in f"{w.get('title', '')} {w.get('app', '')}".lower()), None)
        try:
            app = self._running(hit["app"] if hit else title)
            return bool(app and app.activateWithOptions_(2))    # 2: ignoring other apps
        except Exception:
            return False

    # ---- sound ----
    def get_volume(self) -> int | None:
        r = proc.osascript(_GET_VOLUME)
        try:
            return max(0, min(100, int(r.out.strip()))) if r.ok else None
        except ValueError:          # "missing value": the output device has no volume control
            return None

    def set_volume(self, percent: int) -> None:
        _osa(_SET_VOLUME, str(max(0, min(100, int(percent)))),
             fail="I could not change the volume.")

    def set_output_muted(self, muted: bool) -> None:
        _osa(_SET_MUTED, "true" if muted else "false", fail="I could not change the mute.")

    def mic_muted(self) -> bool | None:
        """Default input muted, or its volume at zero. CoreAudio directly: no process."""
        try:
            lib = _cdll(_COREAUDIO)

            def read(obj: int, selector: bytes, scope: bytes, value: Any) -> Any:
                addr = (ctypes.c_uint32 * 3)(_fourcc(selector), _fourcc(scope), 0)
                size = ctypes.c_uint32(ctypes.sizeof(value))
                status = lib.AudioObjectGetPropertyData(
                    ctypes.c_uint32(obj), ctypes.byref(addr), ctypes.c_uint32(0), None,
                    ctypes.byref(size), ctypes.byref(value))
                return value.value if status == 0 else None

            device = read(1, b"dIn ", b"glob", ctypes.c_uint32())    # 1 = the system object
            if not device:
                return None
            muted = read(device, b"mute", b"inpt", ctypes.c_uint32())
            if muted == 1:
                return True
            volume = read(device, b"volm", b"inpt", ctypes.c_float())
            if volume is not None:
                return volume < 0.005
            return False if muted == 0 else None   # many USB mics: a mute switch, no volume
        except Exception:
            return None

    def _players(self) -> list[str]:
        try:
            names = _process_names()
        except Exception:
            return []
        return [p for p in _PLAYERS if p in names]

    def media_volumes(self) -> dict[str, int]:
        out: dict[str, int] = {}
        for player in self._players():
            r = proc.osascript(_PLAYER_GET[player], timeout=3.0)
            if r.ok and r.out.strip().isdigit():
                out[player] = int(r.out.strip())
        return out

    def set_media_volume(self, app: str, percent: int) -> None:
        player = next((p for p in _PLAYERS if p.lower() == app.strip().lower()), None)
        if player is None:
            raise PlatformError(f"I cannot set the volume of {app.strip()}.")
        if player not in self._players():
            return      # scripting a player that is not running would launch it
        _osa(_PLAYER_SET[player], str(max(0, min(100, int(percent)))),
             fail=f"I could not change the {player} volume.")

    # ---- system ----
    def power(self, action: str) -> None:
        if action == "lock":
            try:        # the real lock; sleeping the display locks only with some settings
                if _cdll(_LOGIN).SACLockScreenImmediate() == 0:
                    return
            except Exception:
                pass
            _osa(_LOCK_KEYS, fail="I could not lock the screen.")
        elif action == "sleep_display":
            _run(["pmset", "displaysleepnow"], "I could not sleep the display.")
        elif action in _POWER:
            _osa(_POWER[action], fail=f"I could not {action} the computer.")
        else:
            raise PlatformError()

    def toggle(self, what: str) -> str:
        if what == "dark_mode":
            return "on" if _osa(_DARK, fail="I could not switch dark mode.") == "true" else "off"
        if what != "wifi":
            raise PlatformError()
        fail = "I could not switch Wi-Fi."
        ports = proc.run(["networksetup", "-listallhardwareports"]).out
        found = re.search(r"Hardware Port: (?:Wi-Fi|AirPort)\s+Device: (\S+)", ports)
        device = found.group(1) if found else "en0"
        now = _run(["networksetup", "-getairportpower", device], fail).strip().lower()
        new = "off" if now.endswith("on") else "on"
        _run(["networksetup", "-setairportpower", device, new], fail)
        return new

    def brightness(self, delta: int) -> None:
        if not delta:
            return
        # Key codes 144/145 are the brightness keys; one press is a sixteenth of the range.
        _osa(_KEY, "144" if delta > 0 else "145", str(max(1, round(abs(delta) / 6.25))),
             fail="I could not change the brightness.")

    def set_wallpaper(self, path: str) -> None:
        if not Path(path).is_file():
            raise PlatformError("I could not find that picture.")
        try:
            appkit = _mod("AppKit")
            url = _mod("Foundation").NSURL.fileURLWithPath_(str(path))
            for screen in appkit.NSScreen.screens():
                ok, _err = self._workspace().setDesktopImageURL_forScreen_options_error_(
                    url, screen, {}, None)
                if not ok:
                    raise PlatformError("I could not set the wallpaper.")
        except PlatformError:
            raise
        except Exception as e:
            raise PlatformError("I could not set the wallpaper.") from e

    def notify(self, title: str, text: str) -> None:
        _osa(_NOTIFY, title, text, fail="I could not show a notification.")

    # ---- app integration ----
    def register_hotkey(self, combo: str, fn: Callable[[bool], None]) -> Callable[[], None]:
        parts = [p.strip() for p in combo.lower().split("+") if p.strip()]
        if not parts:
            return lambda: None
        *mods, key = parts
        if key not in _KEYCODES or any(m not in _MODIFIERS for m in mods):
            raise PlatformError(f"I do not know the hotkey {combo}.")
        mask = 0
        for m in mods:
            mask |= _MODIFIERS[m]
        self._hotkey_seq += 1
        ident = self._hotkey_seq
        u32, ptr = ctypes.c_uint32, ctypes.c_void_p
        try:
            lib = _cdll(_CARBON)
            handler_t = ctypes.CFUNCTYPE(ctypes.c_int32, ptr, ptr, ptr)
            lib.GetApplicationEventTarget.restype = ptr
            lib.GetEventKind.argtypes, lib.GetEventKind.restype = [ptr], u32
            lib.GetEventParameter.argtypes = [ptr, u32, u32, ptr, ctypes.c_ulong, ptr, ptr]
            lib.InstallEventHandler.argtypes = [ptr, handler_t, ctypes.c_ulong, ptr, ptr, ptr]
            lib.RegisterEventHotKey.argtypes = [u32, u32, _HotKeyID, ptr, u32, ptr]
            lib.UnregisterEventHotKey.argtypes = [ptr]
            lib.RemoveEventHandler.argtypes = [ptr]

            def on_event(_call: Any, event: Any, _data: Any) -> int:
                try:
                    got = _HotKeyID()
                    lib.GetEventParameter(event, _fourcc(b"----"), _fourcc(b"hkid"), None,
                                          ctypes.sizeof(got), None, ctypes.byref(got))
                    if (got.signature, got.id) != (_fourcc(b"ALFD"), ident):
                        return -9874    # eventNotHandledErr: pass it on, or the newest
                                        # handler would swallow every other hotkey
                    fn(lib.GetEventKind(event) == 5)    # 5 pressed, 6 released
                except Exception:
                    _log.exception("hotkey listener failed")
                return 0

            callback = handler_t(on_event)
            target = lib.GetApplicationEventTarget()
            kinds = (u32 * 4)(_fourcc(b"keyb"), 5, _fourcc(b"keyb"), 6)
            handler, hotkey = ptr(), ptr()
            if lib.InstallEventHandler(target, callback, 2, ctypes.byref(kinds), None,
                                       ctypes.byref(handler)):
                raise PlatformError("I could not set up the hotkey.")
            if lib.RegisterEventHotKey(_KEYCODES[key], mask, _HotKeyID(_fourcc(b"ALFD"), ident),
                                       target, 0, ctypes.byref(hotkey)):
                lib.RemoveEventHandler(handler)
                raise PlatformError(f"The hotkey {combo} is already taken.")
        except PlatformError:
            raise
        except Exception as e:
            raise PlatformError("Global hotkeys are not available.") from e
        self._hotkeys[ident] = (callback, handler, hotkey)

        def unregister() -> None:
            if self._hotkeys.pop(ident, None):
                lib.UnregisterEventHotKey(hotkey)
                lib.RemoveEventHandler(handler)
        return unregister

    def _agent(self) -> Path:
        return Path.home() / "Library" / "LaunchAgents" / f"{LABEL}.plist"

    def set_autostart(self, enabled: bool) -> None:
        import plistlib
        agent = self._agent()
        try:
            agent.with_name("com.jarvis.assistant.plist").unlink(missing_ok=True)   # legacy name
            if enabled:
                root = paths.code_root()
                out = str(paths.log_dir() / "launchd.log")
                # launchd gives a bare PATH and no LANG; without them child tools are not
                # found and their output fails to decode.
                env = {"LANG": "en_US.UTF-8", "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
                       "ALFRED_ROOT": str(paths.data_root())}
                store.atomic_write_text(agent, plistlib.dumps({
                    "Label": LABEL, "ProgramArguments": [sys.executable, str(root / "main.py")],
                    "RunAtLoad": True, "WorkingDirectory": str(root),
                    "EnvironmentVariables": env, "StandardOutPath": out,
                    "StandardErrorPath": out}).decode("utf-8"))
                # Not bootstrapped now: RunAtLoad would start a second Alfred beside this one.
                # launchd loads the file itself at the next login.
                return
            agent.unlink(missing_ok=True)
        except OSError as e:
            raise PlatformError("I could not change the start at login setting.") from e
        # Unload a loaded job, unless this process IS that job: bootout would kill us.
        if os.environ.get("XPC_SERVICE_NAME") != LABEL:
            proc.run(["launchctl", "bootout", f"gui/{os.getuid()}/{LABEL}"])

    def autostart_enabled(self) -> bool:
        return self._agent().is_file()

    def frost(self, window_handle: int, enabled: bool) -> bool:
        try:
            window = _mod("objc").objc_object(c_void_p=int(window_handle)).window()
            if window is None:
                return False
            window.setOpaque_(False)
            window.setBackgroundColor_(_mod("AppKit").NSColor.clearColor())
            cg = _cdll(_COREGRAPHICS)
            cg.CGSDefaultConnectionForThread.restype = ctypes.c_void_p
            cg.CGSSetWindowBackgroundBlurRadius.argtypes = [
                ctypes.c_void_p, ctypes.c_int, ctypes.c_int]
            return cg.CGSSetWindowBackgroundBlurRadius(
                cg.CGSDefaultConnectionForThread(), int(window.windowNumber()),
                30 if enabled else 0) == 0
        except Exception:
            _log.exception("frost failed")
            return False

    def set_app_icon(self, png_path: str) -> bool:
        try:
            appkit = _mod("AppKit")
            image = appkit.NSImage.alloc().initWithContentsOfFile_(str(png_path))
            if image is None:
                return False
            # AppKit is main-thread only; tools call this from a worker.
            appkit.NSApplication.sharedApplication(
            ).performSelectorOnMainThread_withObject_waitUntilDone_(
                "setApplicationIconImage:", image, False)
            return True
        except Exception:
            return False

    def permissions(self) -> dict[str, bool]:
        """accessibility: granted. The others: not refused (macOS asks on first use)."""
        def probe(fn: Callable[[], bool], unknown: bool) -> bool:
            try:
                return bool(fn())
            except Exception:
                return unknown

        def accessibility() -> bool:
            lib = _cdll(_APPSERVICES)
            lib.AXIsProcessTrusted.restype = ctypes.c_bool
            return lib.AXIsProcessTrusted()

        def automation() -> bool:
            class Desc(ctypes.Structure):       # AEDesc; the header packs it to 2 bytes
                _pack_ = 2
                _fields_ = [("kind", ctypes.c_uint32), ("data", ctypes.c_void_p)]
            lib, target, desc = _cdll(_CORESERVICES), b"com.apple.systemevents", Desc()
            wild = ctypes.c_uint32(_fourcc(b"****"))
            lib.AECreateDesc(ctypes.c_uint32(_fourcc(b"bund")), target,
                             ctypes.c_long(len(target)), ctypes.byref(desc))
            try:        # asks nothing; -1743 is "the user said no"
                return lib.AEDeterminePermissionToAutomateTarget(
                    ctypes.byref(desc), wild, wild, False) != -1743
            finally:
                lib.AEDisposeDesc(ctypes.byref(desc))

        def capture(kind: str) -> Callable[[], bool]:
            def check() -> bool:
                objc = _mod("objc")
                objc.loadBundle("AVFoundation", {}, bundle_path=_AVFOUNDATION)
                status = objc.lookUpClass("AVCaptureDevice").authorizationStatusForMediaType_(kind)
                return status not in (1, 2)     # restricted, denied
            return check

        return {"accessibility": probe(accessibility, False), "automation": probe(automation, True),
                "microphone": probe(capture("soun"), True), "camera": probe(capture("vide"), True)}
