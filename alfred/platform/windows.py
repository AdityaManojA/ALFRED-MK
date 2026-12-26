"""Windows backend: pycaw sound, pygetwindow windows, registry settings, user32 through
ctypes. Nothing Windows-only is imported at module level and nothing here polls."""
from __future__ import annotations

import os
import re
import sys
import threading
from pathlib import Path
from typing import Any, Callable

from alfred import paths, proc
from alfred.platform import PlatformError
from alfred.platform.base import BasePlatform

_RUN_KEY = r"Software\Microsoft\Windows\CurrentVersion\Run"
_RUN_NAME = "ALFRED_AI"
_THEME_KEY = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"
_THEME_VALUES = ("AppsUseLightTheme", "SystemUsesLightTheme")
_MODS = {"alt": 1, "ctrl": 2, "control": 2, "mod": 2, "shift": 4, "win": 8, "cmd": 8}
_KEYS = {"space": 0x20, "enter": 0x0D, "return": 0x0D, "tab": 0x09, "esc": 0x1B,
         "escape": 0x1B, **{f"f{n}": 0x6F + n for n in range(1, 13)}}
_BROWSERS = {"chrome": "chrome", "google chrome": "chrome", "edge": "msedge",
             "microsoft edge": "msedge", "firefox": "firefox", "brave": "brave"}
_APPS = {**_BROWSERS, "calculator": "calc", "settings": "ms-settings:", "terminal": "wt",
         "file explorer": "explorer", "task manager": "taskmgr", "paint": "mspaint",
         "vscode": "code", "visual studio code": "code", "word": "winword",
         "powerpoint": "powerpnt"}
# A real scheme and no spaces or quotes: startfile runs a bare path or a file: URL as a program.
_URL = re.compile(r'(?!file:)[a-z][a-z0-9+.-]+:[^\s"]+$', re.I)
_WM_HOTKEY, _WM_QUIT, _WM_KEYUP, _WM_SYSKEYUP = 0x0312, 0x0012, 0x0101, 0x0105
_WIFI = ("$a = Get-NetAdapter -Physical | Where-Object {$_.PhysicalMediaType -eq "
         "'Native 802.11'} | Select-Object -First 1; if (-not $a) { exit 3 }; "
         "if ($a.Status -eq 'Disabled') { Enable-NetAdapter -Name $a.Name -Confirm:$false; "
         "'on' } else { Disable-NetAdapter -Name $a.Name -Confirm:$false; 'off' }")
_BRIGHT = ("$b = (Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightness)"
           ".CurrentBrightness; $n = [Math]::Max(0, [Math]::Min(100, $b + (%d))); "
           "Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightnessMethods | "
           "Invoke-CimMethod -MethodName WmiSetBrightness "
           "-Arguments @{Timeout = 1; Brightness = [byte]$n}")


def _user32() -> Any:
    import ctypes
    u = ctypes.windll.user32
    u.SetWindowsHookExW.restype = ctypes.c_void_p      # a hook handle is pointer-sized
    return u


def _endpoint(mic: bool = False) -> Any:
    """The IAudioEndpointVolume of the default speaker or microphone."""
    try:
        import comtypes
        from pycaw.pycaw import AudioUtilities, IAudioEndpointVolume
        comtypes.CoInitialize()                        # tools run on pool threads
        dev = AudioUtilities.GetMicrophone() if mic else AudioUtilities.GetSpeakers()
        ready = getattr(dev, "EndpointVolume", None)   # pycaw 2025 wraps the device
        if ready is not None:
            return ready
        return dev.Activate(IAudioEndpointVolume._iid_, comtypes.CLSCTX_ALL,
                            None).QueryInterface(IAudioEndpointVolume)
    except Exception as e:
        raise PlatformError("I could not reach the sound device.") from e


def _sessions() -> list[tuple[str, Any]]:
    """(app name, ISimpleAudioVolume) for every program that is making sound."""
    try:
        import comtypes
        from pycaw.pycaw import AudioUtilities
        comtypes.CoInitialize()
        return [(Path(s.Process.name()).stem.capitalize(), s.SimpleAudioVolume)
                for s in AudioUtilities.GetAllSessions() if s.Process]
    except Exception:
        return []


def _app_of(hwnd: int) -> str:
    try:
        import ctypes
        import psutil
        pid = ctypes.c_ulong()
        _user32().GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        return Path(psutil.Process(pid.value).name()).stem
    except Exception:
        return ""


def _parse_combo(combo: str) -> tuple[int, int]:
    mods, vk = 0, 0
    for part in combo.lower().replace(" ", "").split("+"):
        if part in _MODS:
            mods |= _MODS[part]
            continue
        vk = _KEYS.get(part) or (ord(part.upper()) if len(part) == 1 and part.isalnum() else 0)
        if not vk:
            break
    if not vk:
        raise PlatformError(f"I do not know the shortcut {combo}.")
    return mods, vk


class WindowsPlatform(BasePlatform):
    name = "windows"
    can_move_windows = True

    # ---- apps and windows ----
    def frontmost(self) -> tuple[str, str]:
        try:
            import ctypes
            u = _user32()
            hwnd = u.GetForegroundWindow()
            title = ctypes.create_unicode_buffer(512)
            u.GetWindowTextW(hwnd, title, 512)
            return (_app_of(hwnd), title.value)
        except Exception:
            return ("", "")

    def open_app(self, name: str) -> str:
        want = _APPS.get(name.strip().lower(), name.strip())
        # A slash would start any file on disk or on a network share, not an installed app.
        if not want or want.startswith("-") or "/" in want or "\\" in want:
            raise PlatformError("I did not catch which app to open.")
        try:           # ShellExecute: resolves App Paths, never goes through a shell parser
            os.startfile(want)                         # type: ignore[attr-defined]
        except (OSError, AttributeError) as e:
            raise PlatformError(f"I could not open {name}.") from e
        return want

    def open_url(self, url: str, browser: str = "") -> None:
        url, exe = url.strip(), _BROWSERS.get(browser.strip().lower())
        if not _URL.match(url):
            raise PlatformError("That is not a web address.")
        for target in ([(exe, "open", url)] if exe else []) + [(url,)]:   # named, else default
            try:
                return os.startfile(*target)           # type: ignore[attr-defined]
            except (OSError, AttributeError):
                pass
        raise PlatformError("I could not open the browser.")

    def running_apps(self) -> list[str]:
        return sorted({w["app"] for w in self.windows() if w["app"]})

    def quit_app(self, name: str) -> None:
        image = name if name.lower().endswith(".exe") else f"{name}.exe"
        # taskkill reads * as a wildcard: "*" would close every program.
        if "*" in name or not name.strip() or not proc.run(["taskkill", "/IM", image]).ok:
            raise PlatformError(f"I could not close {name}.")

    def kill_process(self, pid: int) -> None:
        if not proc.run(["taskkill", "/PID", str(int(pid)), "/F"]).ok:
            raise PlatformError("I could not stop that process.")

    def windows(self) -> list[dict]:
        try:
            import pygetwindow
            found = [w for w in pygetwindow.getAllWindows() if w.title]
        except Exception:
            return []
        return [{"app": _app_of(w._hWnd), "title": w.title, "x": w.left, "y": w.top,
                 "w": w.width, "h": w.height, "id": w._hWnd} for w in found]

    def _window(self, window_id: object) -> Any:
        try:
            import pygetwindow
            return next(w for w in pygetwindow.getAllWindows() if str(w._hWnd) == str(window_id))
        except Exception as e:
            raise PlatformError("I could not find that window.") from e

    def move_window(self, window_id: object, x: int, y: int, w: int, h: int) -> None:
        win = self._window(window_id)
        try:
            win.restore()                              # a maximised window ignores a move
            win.moveTo(int(x), int(y))
            win.resizeTo(int(w), int(h))
        except Exception as e:
            raise PlatformError("I could not move that window.") from e

    def window_state(self, window_id: object, state: str) -> None:
        method = "maximize" if state == "fullscreen" else state
        if method not in ("minimize", "maximize", "restore", "close"):
            raise PlatformError()
        win = self._window(window_id)
        try:
            getattr(win, method)()
        except Exception as e:
            raise PlatformError("I could not change that window.") from e

    def focus_window(self, title: str) -> bool:
        try:
            import pygetwindow
            pygetwindow.getWindowsWithTitle(title)[0].activate()
            return True
        except Exception:
            return False

    # ---- sound ----
    def get_volume(self) -> int | None:
        try:
            return max(0, min(100, round(_endpoint().GetMasterVolumeLevelScalar() * 100)))
        except Exception:
            return None

    def set_volume(self, percent: int) -> None:
        _endpoint().SetMasterVolumeLevelScalar(max(0, min(100, int(percent))) / 100, None)

    def set_output_muted(self, muted: bool) -> None:
        _endpoint().SetMute(1 if muted else 0, None)

    def mic_muted(self) -> bool | None:
        try:
            return bool(_endpoint(mic=True).GetMute())
        except Exception:
            return None

    def media_volumes(self) -> dict[str, int]:
        return {app: round(vol.GetMasterVolume() * 100) for app, vol in _sessions()}

    def set_media_volume(self, app: str, percent: int) -> None:
        hit = [vol for name, vol in _sessions() if name.lower() == app.lower()]
        if not hit:
            raise PlatformError(f"{app} is not playing anything.")
        for vol in hit:
            vol.SetMasterVolume(max(0, min(100, int(percent))) / 100, None)

    # ---- system ----
    def power(self, action: str) -> None:
        if action == "lock":
            done = bool(_user32().LockWorkStation())
        elif action == "sleep_display":                # WM_SYSCOMMAND, SC_MONITORPOWER, off
            done = bool(_user32().PostMessageW(0xFFFF, 0x0112, 0xF170, 2))
        elif action in ("restart", "shutdown"):
            done = proc.run(["shutdown", "/r" if action == "restart" else "/s", "/t", "10"]).ok
        else:
            raise PlatformError()
        if not done:
            raise PlatformError("Windows refused that.")

    def toggle(self, what: str) -> str:
        if what == "wifi":
            r = proc.run(["powershell", "-NoProfile", "-Command", _WIFI], timeout=20)
            if not r.ok or r.out.strip() not in ("on", "off"):
                raise PlatformError("I could not switch Wi-Fi. It may need administrator rights.")
            return r.out.strip()
        if what != "dark_mode":
            raise PlatformError()
        try:
            import winreg as reg
            access = reg.KEY_READ | reg.KEY_SET_VALUE
            with reg.OpenKey(reg.HKEY_CURRENT_USER, _THEME_KEY, 0, access) as key:
                light = 0 if reg.QueryValueEx(key, _THEME_VALUES[0])[0] else 1
                for value in _THEME_VALUES:
                    reg.SetValueEx(key, value, 0, reg.REG_DWORD, light)
        except OSError as e:
            raise PlatformError("I could not change the theme.") from e
        # WM_SETTINGCHANGE: open windows repaint on this message
        _user32().SendMessageTimeoutW(0xFFFF, 0x001A, 0, "ImmersiveColorSet", 2, 200, None)
        return "off" if light else "on"

    def brightness(self, delta: int) -> None:
        if not proc.run(["powershell", "-NoProfile", "-Command", _BRIGHT % int(delta)]).ok:
            raise PlatformError("I could not change the brightness on this display.")

    def set_wallpaper(self, path: str) -> None:
        full = str(Path(path).expanduser().resolve())
        # SPI_SETDESKWALLPAPER; 3 = save to the profile and tell open windows
        if not (os.path.isfile(full) and _user32().SystemParametersInfoW(20, 0, full, 3)):
            raise PlatformError("I could not set that picture as the wallpaper.")

    def notify(self, title: str, text: str) -> None:
        try:
            from win10toast import ToastNotifier
            ToastNotifier().show_toast(title, text, duration=5, threaded=True)
        except Exception as e:
            raise PlatformError("I could not show a notification.") from e

    # ---- app integration ----
    def register_hotkey(self, combo: str, fn: Callable[[bool], None]) -> Callable[[], None]:
        if not combo:
            return lambda: None
        import ctypes
        from ctypes import wintypes
        mods, vk = _parse_combo(combo)
        u = _user32()
        ready = threading.Event()
        state: dict[str, Any] = {"ok": False, "tid": 0, "hook": None}

        def unhook() -> None:
            if state["hook"]:
                u.UnhookWindowsHookEx(ctypes.c_void_p(state["hook"]))
                state["hook"] = None

        def on_key(code: int, wparam: int, lparam: int) -> int:
            # lparam points at a KBDLLHOOKSTRUCT; its first field is the key code.
            if (code == 0 and wparam in (_WM_KEYUP, _WM_SYSKEYUP) and state["hook"]
                    and ctypes.cast(lparam, ctypes.POINTER(wintypes.DWORD))[0] == vk):
                unhook()
                fn(False)
            return u.CallNextHookEx(None, code, wintypes.WPARAM(wparam), wintypes.LPARAM(lparam))

        hook_proc = getattr(ctypes, "WINFUNCTYPE", ctypes.CFUNCTYPE)(
            ctypes.c_ssize_t, ctypes.c_int, wintypes.WPARAM, wintypes.LPARAM)(on_key)

        def pump() -> None:
            state["tid"] = threading.get_native_id()
            state["ok"] = bool(u.RegisterHotKey(None, 1, mods | 0x4000, vk))   # no auto-repeat
            ready.set()
            if not state["ok"]:
                return
            msg = wintypes.MSG()
            # GetMessage blocks in the kernel: no wake-ups until the key or the quit message.
            while u.GetMessageW(ctypes.byref(msg), None, 0, 0) > 0:
                if msg.message == _WM_HOTKEY and not state["hook"]:
                    # The release arrives through a keyboard hook that lives only while held.
                    state["hook"] = u.SetWindowsHookExW(13, hook_proc, None, 0)
                    fn(True)
                    if not state["hook"]:              # no hook, no release event: end it now
                        fn(False)
            unhook()
            u.UnregisterHotKey(None, 1)

        threading.Thread(target=pump, name="alfred-hotkey", daemon=True).start()
        ready.wait(2.0)
        if not state["ok"]:
            raise PlatformError(f"The shortcut {combo} is already taken.")
        return lambda: u.PostThreadMessageW(state["tid"], _WM_QUIT, 0, 0)

    def set_autostart(self, enabled: bool) -> None:
        exe = Path(sys.executable).with_name("pythonw.exe")        # no console window
        command = f'"{exe if exe.exists() else sys.executable}" "{paths.code_root() / "main.py"}"'
        try:
            import winreg as reg
            with reg.OpenKey(reg.HKEY_CURRENT_USER, _RUN_KEY, 0, reg.KEY_SET_VALUE) as key:
                if enabled:
                    reg.SetValueEx(key, _RUN_NAME, 0, reg.REG_SZ, command)
                for stale in ("JARVIS_AI",) if enabled else ("JARVIS_AI", _RUN_NAME):
                    try:
                        reg.DeleteValue(key, stale)
                    except OSError:
                        pass
        except OSError as e:
            raise PlatformError("I could not change the startup setting.") from e

    def autostart_enabled(self) -> bool:
        try:
            import winreg as reg
            with reg.OpenKey(reg.HKEY_CURRENT_USER, _RUN_KEY) as key:
                return bool(reg.QueryValueEx(key, _RUN_NAME)[0])
        except OSError:
            return False

    def frost(self, window_handle: int, enabled: bool) -> bool:
        try:
            import ctypes

            class Data(ctypes.Structure):
                _fields_ = [("attr", ctypes.c_int), ("data", ctypes.c_void_p),
                            ("size", ctypes.c_size_t)]

            # ACCENT_POLICY {state, flags, colour, animation}; state 4 = acrylic blur behind
            accent = (ctypes.c_int * 4)(4 if enabled else 0, 0, 0x01000000, 0)
            data = Data(19, ctypes.addressof(accent), ctypes.sizeof(accent))   # 19: accent policy
            return bool(_user32().SetWindowCompositionAttribute(int(window_handle),
                                                                ctypes.byref(data)))
        except Exception:
            return False

    def permissions(self) -> dict[str, bool]:
        # Windows asks per device at first use; there is nothing to grant up front.
        return {"accessibility": True, "automation": True, "microphone": True, "camera": True}
