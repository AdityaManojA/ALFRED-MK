"""Windows and Linux backends, driven on any OS through fakes: fake_proc for programs,
stand-in modules for pycaw / winreg / pygetwindow / win10toast, a fake user32."""
from __future__ import annotations

import ctypes
import inspect
import os
import sys
import threading
import types
from pathlib import Path

import pytest

from alfred import paths
from alfred.platform import Platform, PlatformError
from alfred.platform import linux as linux_mod
from alfred.platform import windows as win_mod
from alfred.platform.linux import LinuxPlatform
from alfred.platform.windows import WindowsPlatform

WINDOWS_ONLY = ("pycaw", "comtypes", "winreg", "pygetwindow", "win10toast")


def test_backends_import_without_their_os_packages():
    assert not [m for m in WINDOWS_ONLY if m in sys.modules]
    assert (WindowsPlatform().name, LinuxPlatform().name) == ("windows", "linux")
    assert WindowsPlatform.can_move_windows is True


@pytest.mark.parametrize("cls", [WindowsPlatform, LinuxPlatform])
def test_every_protocol_method_keeps_its_signature(cls):
    for name, member in vars(Platform).items():
        if not name.startswith("_") and callable(member):
            assert inspect.signature(getattr(cls, name)) == inspect.signature(member), name


# ---------------------------------------------------------------- Windows fakes
class Endpoint:
    def __init__(self) -> None:
        self.level, self.muted = 0.4, 0

    def GetMasterVolumeLevelScalar(self) -> float: return self.level
    def SetMasterVolumeLevelScalar(self, level: float, _ctx) -> None: self.level = level
    def SetMute(self, muted: int, _ctx) -> None: self.muted = muted
    def GetMute(self) -> int: return self.muted
    def GetMasterVolume(self) -> float: return self.level
    def SetMasterVolume(self, level: float, _ctx) -> None: self.level = level


@pytest.fixture
def sound(monkeypatch):
    """Fake pycaw + comtypes: a speaker, a microphone, one playing app."""
    box = types.SimpleNamespace(speaker=Endpoint(), mic=Endpoint(), spotify=Endpoint())
    session = types.SimpleNamespace(Process=types.SimpleNamespace(name=lambda: "spotify.exe"),
                                    SimpleAudioVolume=box.spotify)
    silent = types.SimpleNamespace(Process=None, SimpleAudioVolume=Endpoint())
    utils = types.SimpleNamespace(
        GetSpeakers=lambda: types.SimpleNamespace(EndpointVolume=box.speaker),
        GetMicrophone=lambda: types.SimpleNamespace(EndpointVolume=box.mic),
        GetAllSessions=lambda: [session, silent])
    pycaw = types.ModuleType("pycaw.pycaw")
    pycaw.AudioUtilities, pycaw.IAudioEndpointVolume = utils, object
    comtypes = types.ModuleType("comtypes")
    comtypes.CoInitialize, comtypes.CLSCTX_ALL = (lambda: None), 23
    monkeypatch.setitem(sys.modules, "pycaw", types.ModuleType("pycaw"))
    monkeypatch.setitem(sys.modules, "pycaw.pycaw", pycaw)
    monkeypatch.setitem(sys.modules, "comtypes", comtypes)
    return box


class Registry(types.ModuleType):
    """Fake winreg over a dict {(path, name): value}."""
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, REG_DWORD = "HKCU", 1, 2, 1, 4

    def __init__(self) -> None:
        super().__init__("winreg")
        self.values: dict[tuple[str, str], object] = {}

    def OpenKey(self, root, path, reserved=0, access=1):
        class Key(str):
            def __enter__(self): return self
            def __exit__(self, *exc): return False
        return Key(path)

    def QueryValueEx(self, key, name):
        if (key, name) not in self.values:
            raise FileNotFoundError(name)
        return (self.values[(key, name)], 1)

    def SetValueEx(self, key, name, reserved, kind, value) -> None:
        self.values[(str(key), name)] = value

    def DeleteValue(self, key, name) -> None:
        if self.values.pop((str(key), name), None) is None:
            raise FileNotFoundError(name)


@pytest.fixture
def registry(monkeypatch) -> Registry:
    reg = Registry()
    monkeypatch.setitem(sys.modules, "winreg", reg)
    return reg


class User32:
    """Records calls; every function answers 1 unless told otherwise."""
    def __init__(self) -> None:
        self.calls: list[tuple] = []
        self.answers: dict[str, object] = {}
        self.pending = [win_mod._WM_HOTKEY]
        self.quit = threading.Event()
        self.hooked = threading.Event()
        self.hook_proc = None

    def __getattr__(self, name: str):
        def call(*args):
            self.calls.append((name, args))
            return self.answers.get(name, 1)
        return call

    def GetMessageW(self, ref, *_):
        if self.pending:
            ref._obj.message = self.pending.pop(0)
            return 1
        self.hooked.set()
        self.quit.wait(2)
        return 0

    def SetWindowsHookExW(self, kind, hook_proc, module, thread):
        self.hook_proc = hook_proc
        return self.answers.get("SetWindowsHookExW", 77)

    def SetWindowCompositionAttribute(self, hwnd, ref):
        data = ref._obj                   # the policy is only alive during the call: read it now
        state = ctypes.cast(data.data, ctypes.POINTER(ctypes.c_int))[0]
        self.calls.append(("SetWindowCompositionAttribute", (hwnd, data.attr, data.size, state)))
        return 1

    def PostThreadMessageW(self, tid, message, *_):
        self.calls.append(("PostThreadMessageW", (message,)))
        self.quit.set()

    def named(self, name: str) -> list[tuple]:
        return [args for n, args in self.calls if n == name]


@pytest.fixture
def user32(monkeypatch) -> User32:
    u = User32()
    monkeypatch.setattr(win_mod, "_user32", lambda: u)
    return u


# ---------------------------------------------------------------- Windows
def test_windows_processes_go_through_proc(fake_proc):
    w = WindowsPlatform()
    for prefix in (("shutdown",), ("taskkill",), ("powershell",)):
        fake_proc.on(*prefix)
    w.power("restart")
    w.power("shutdown")
    w.quit_app("Notepad")
    w.kill_process(42)
    w.brightness(-10)
    assert fake_proc.calls[:4] == [["shutdown", "/r", "/t", "10"], ["shutdown", "/s", "/t", "10"],
                                   ["taskkill", "/IM", "Notepad.exe"],
                                   ["taskkill", "/PID", "42", "/F"]]
    assert fake_proc.calls[4][:3] == ["powershell", "-NoProfile", "-Command"]
    assert "$b + (-10)" in fake_proc.calls[4][3]
    fake_proc.on("taskkill", code=128)
    with pytest.raises(PlatformError, match="could not close Notepad"):
        w.quit_app("Notepad")


def test_windows_wifi_reports_the_new_state_or_says_why_not(fake_proc):
    fake_proc.on("powershell", out="off\n")
    assert WindowsPlatform().toggle("wifi") == "off"
    fake_proc.on("powershell", code=1, err="Access is denied")
    with pytest.raises(PlatformError, match="administrator"):
        WindowsPlatform().toggle("wifi")


def test_windows_lock_sleep_and_unknown_actions(user32):
    w = WindowsPlatform()
    w.power("lock")
    w.power("sleep_display")
    assert user32.named("LockWorkStation") and user32.named("PostMessageW")[0][2:] == (0xF170, 2)
    user32.answers["LockWorkStation"] = 0
    with pytest.raises(PlatformError):
        w.power("lock")
    for call in (lambda: w.power("hibernate"), lambda: w.toggle("bluetooth"),
                 lambda: w.window_state(1, "shade"), lambda: w.set_wallpaper("a.png")):
        with pytest.raises(PlatformError, match="not supported"):
            call()


def test_windows_volume_and_mute_use_pycaw(sound):
    w = WindowsPlatform()
    assert w.get_volume() == 40
    w.set_volume(130)
    w.set_output_muted(True)
    assert (sound.speaker.level, sound.speaker.muted) == (1.0, 1)
    assert w.mic_muted() is False
    sound.mic.muted = 1
    assert w.mic_muted() is True
    assert w.media_volumes() == {"Spotify": 40}
    w.set_media_volume("spotify", 25)
    assert sound.spotify.level == 0.25
    with pytest.raises(PlatformError, match="Vlc is not playing"):
        w.set_media_volume("Vlc", 10)


def test_windows_sound_without_pycaw_is_a_sentence_not_a_crash(monkeypatch):
    monkeypatch.setitem(sys.modules, "comtypes", None)       # import fails, as on macOS
    w = WindowsPlatform()
    assert w.get_volume() is None and w.mic_muted() is None and w.media_volumes() == {}
    with pytest.raises(PlatformError, match="sound device"):
        w.set_volume(10)


def test_windows_dark_mode_flips_both_registry_values(registry, user32):
    for name in win_mod._THEME_VALUES:
        registry.values[(win_mod._THEME_KEY, name)] = 1
    w = WindowsPlatform()
    assert w.toggle("dark_mode") == "on"
    assert [registry.values[(win_mod._THEME_KEY, n)] for n in win_mod._THEME_VALUES] == [0, 0]
    assert user32.named("SendMessageTimeoutW")[0][3] == "ImmersiveColorSet"
    assert w.toggle("dark_mode") == "off"
    registry.values.clear()
    with pytest.raises(PlatformError, match="theme"):
        w.toggle("dark_mode")


def test_windows_autostart_is_the_run_key(registry, tmp_paths):
    w = WindowsPlatform()
    registry.values[(win_mod._RUN_KEY, "JARVIS_AI")] = "old"
    assert w.autostart_enabled() is False
    w.set_autostart(True)
    command = registry.values[(win_mod._RUN_KEY, "ALFRED_AI")]
    assert command == f'"{sys.executable}" "{paths.code_root() / "main.py"}"'
    assert (win_mod._RUN_KEY, "JARVIS_AI") not in registry.values
    assert w.autostart_enabled() is True
    w.set_autostart(False)
    assert w.autostart_enabled() is False
    w.set_autostart(False)                                   # already off: no error


def test_windows_list_and_move_through_pygetwindow(monkeypatch, user32):
    class Win:
        def __init__(self, hwnd, title):
            self._hWnd, self.title, self.did = hwnd, title, []
            self.left, self.top, self.width, self.height = 10, 20, 800, 600

        def __getattr__(self, name):
            return lambda *a: self.did.append((name, a))

    notes, blank = Win(11, "Notes"), Win(12, "")
    gw = types.ModuleType("pygetwindow")
    gw.getAllWindows = lambda: [notes, blank]
    gw.getWindowsWithTitle = lambda title: [x for x in (notes,) if title in x.title]
    monkeypatch.setitem(sys.modules, "pygetwindow", gw)
    monkeypatch.setattr(win_mod, "_app_of", lambda hwnd: "notepad")
    w = WindowsPlatform()
    assert w.windows() == [{"app": "notepad", "title": "Notes", "x": 10, "y": 20, "w": 800,
                            "h": 600, "id": 11}]
    assert w.running_apps() == ["notepad"]
    w.move_window(11, 0, 0, 640, 480)
    w.window_state(11, "fullscreen")
    assert notes.did == [("restore", ()), ("moveTo", (0, 0)), ("resizeTo", (640, 480)),
                         ("maximize", ())]
    assert w.focus_window("Not") is True and w.focus_window("Zzz") is False
    with pytest.raises(PlatformError, match="find that window"):
        w.move_window(99, 0, 0, 1, 1)


def test_windows_without_its_packages_answers_neutrally(monkeypatch):
    for name in ("pygetwindow", "win10toast"):
        monkeypatch.setitem(sys.modules, name, None)
    monkeypatch.delattr(os, "startfile", raising=False)
    w = WindowsPlatform()
    assert w.windows() == [] and w.focus_window("x") is False
    assert w.frost(1, True) is False or sys.platform == "win32"
    with pytest.raises(PlatformError, match="notification"):
        w.notify("Alfred", "Done")
    with pytest.raises(PlatformError, match="could not open Notes"):
        w.open_app("Notes")


def test_windows_open_app_and_notify(monkeypatch):
    opened, shown = [], []
    monkeypatch.setattr(os, "startfile", opened.append, raising=False)
    toast = types.ModuleType("win10toast")
    toast.ToastNotifier = lambda: types.SimpleNamespace(
        show_toast=lambda *a, **kw: shown.append((a, kw)))
    monkeypatch.setitem(sys.modules, "win10toast", toast)
    w = WindowsPlatform()
    assert w.open_app("notepad") == "notepad" and opened == ["notepad"]
    w.notify("Alfred", "Done")
    assert shown == [(("Alfred", "Done"), {"duration": 5, "threaded": True})]


def test_windows_frost_sends_the_acrylic_policy(user32):
    assert WindowsPlatform().frost(1234, True) is True
    assert WindowsPlatform().frost(1234, False) is True
    # (hwnd, attribute, size of the policy, accent state)
    assert user32.named("SetWindowCompositionAttribute") == [(1234, 19, 16, 4), (1234, 19, 16, 0)]


def test_windows_hotkey_reports_press_then_release_then_unregisters(user32):
    events: list[bool] = []
    unregister = WindowsPlatform().register_hotkey("ctrl+shift+space", events.append)
    assert user32.hooked.wait(2)
    assert user32.named("RegisterHotKey")[0] == (None, 1, 2 | 4 | 0x4000, 0x20)
    assert events == [True]
    other, ours = ctypes.c_uint32(0x41), ctypes.c_uint32(0x20)
    user32.hook_proc(0, win_mod._WM_KEYUP, ctypes.addressof(other))     # another key: ignored
    assert events == [True]
    user32.hook_proc(0, win_mod._WM_KEYUP, ctypes.addressof(ours))
    assert events == [True, False] and len(user32.named("UnhookWindowsHookEx")) == 1
    unregister()
    assert user32.quit.is_set() and user32.named("PostThreadMessageW") == [(win_mod._WM_QUIT,)]


def test_windows_hotkey_refusals(user32):
    w = WindowsPlatform()
    assert w.register_hotkey("", lambda down: None)() is None
    with pytest.raises(PlatformError, match="do not know"):
        w.register_hotkey("ctrl+banana", lambda down: None)
    user32.answers["RegisterHotKey"] = 0
    with pytest.raises(PlatformError, match="already taken"):
        w.register_hotkey("ctrl+space", lambda down: None)
    assert win_mod._parse_combo("alt+F4") == (1, 0x73) and win_mod._parse_combo("mod+k") == (2, 75)


def test_windows_hotkey_without_a_hook_still_ends_the_press(user32):
    user32.answers["SetWindowsHookExW"] = None
    events: list[bool] = []
    unregister = WindowsPlatform().register_hotkey("f9", events.append)
    assert user32.hooked.wait(2) and events == [True, False]
    unregister()


# ---------------------------------------------------------------- Linux
def test_linux_volume_is_pactl(fake_proc):
    fake_proc.on("pactl")
    fake_proc.on("pactl", "get-sink-volume", out="Volume: front-left: 42000 /  64% / -11 dB")
    x = LinuxPlatform()
    assert x.get_volume() == 64
    x.set_volume(150)
    x.set_output_muted(True)
    x.set_output_muted(False)
    assert fake_proc.calls == [["pactl", "get-sink-volume", "@DEFAULT_SINK@"],
                               ["pactl", "set-sink-volume", "@DEFAULT_SINK@", "100%"],
                               ["pactl", "set-sink-mute", "@DEFAULT_SINK@", "1"],
                               ["pactl", "set-sink-mute", "@DEFAULT_SINK@", "0"]]
    assert x.mic_muted() is None


def test_linux_per_app_volume(fake_proc):
    fake_proc.on("pactl")
    fake_proc.on("pactl", "list", out=(
        "Sink Input #7\n\tVolume: front-left: 52428 /  80% / -5 dB\n"
        '\tProperties:\n\t\tapplication.name = "Spotify"\n'
        "Sink Input #9\n\tVolume: mono: 6553 /  10%\n"
        '\tProperties:\n\t\tapplication.name = "Firefox"\n'))
    x = LinuxPlatform()
    assert x.media_volumes() == {"Spotify": 80, "Firefox": 10}
    x.set_media_volume("firefox", 35)
    assert fake_proc.calls[-1] == ["pactl", "set-sink-input-volume", "9", "35%"]
    with pytest.raises(PlatformError, match="Vlc is not playing"):
        x.set_media_volume("Vlc", 5)


def test_linux_missing_programs_are_sentences_and_neutral_answers(fake_proc):
    fake_proc.missing.update({"pactl", "wmctrl", "xdotool", "xdg-settings", "gtk-launch", "Gimp",
                              "gimp"})
    fake_proc.strict = False
    x = LinuxPlatform()
    assert x.can_move_windows is False
    assert (x.get_volume(), x.windows(), x.media_volumes(), x.frontmost()) == (None, [], {},
                                                                              ("", ""))
    assert x.default_browser() == "" and x.focus_window("x") is False
    assert fake_proc.calls == []                         # a query never launches a missing tool
    for call in (lambda: x.set_volume(5), lambda: x.notify("a", "b"), lambda: x.toggle("wifi"),
                 lambda: x.move_window("0x1", 0, 0, 1, 1), lambda: x.brightness(10)):
        with pytest.raises(PlatformError, match="is not installed"):
            call()
    with pytest.raises(PlatformError, match="could not find Gimp"):
        x.open_app("Gimp")
    for call in (lambda: x.power("hibernate"), lambda: x.toggle("bluetooth"),
                 lambda: x.window_state("0x1", "shade"), lambda: x.register_hotkey("f9", print)):
        with pytest.raises(PlatformError):
            call()
    assert x.frost(1, True) is False


def test_linux_windows_come_from_wmctrl(fake_proc):
    fake_proc.on("wmctrl")
    fake_proc.on("xdotool")
    fake_proc.on("wmctrl", "-lxG", out=(
        "0x03000007  0 10   64   1280 720  Navigator.firefox  box Mozilla Firefox - Home\n"
        "0x01200003 -1 0    0    1920 1080 desktop_window.Nautilus box Desktop\n"
        "0x04000002  1 0    0    800  600  code.Code          box\n"))
    x = LinuxPlatform()
    assert x.can_move_windows is True
    assert x.windows() == [
        {"app": "firefox", "title": "Mozilla Firefox - Home", "x": 10, "y": 64, "w": 1280,
         "h": 720, "id": "0x03000007"},
        {"app": "Code", "title": "", "x": 0, "y": 0, "w": 800, "h": 600, "id": "0x04000002"}]
    assert x.running_apps() == ["Code", "firefox"]
    fake_proc.calls.clear()
    x.move_window("0x03000007", 0, 0, 960, 1080)
    x.window_state("0x03000007", "maximize")
    x.window_state("0x03000007", "minimize")
    x.window_state("0x03000007", "close")
    assert x.focus_window("Firefox") is True
    assert fake_proc.calls == [
        ["wmctrl", "-i", "-r", "0x03000007", "-b", "remove,maximized_vert,maximized_horz"],
        ["wmctrl", "-i", "-r", "0x03000007", "-e", "0,0,0,960,1080"],
        ["wmctrl", "-i", "-r", "0x03000007", "-b", "add,maximized_vert,maximized_horz"],
        ["xdotool", "windowminimize", "0x03000007"],
        ["wmctrl", "-i", "-c", "0x03000007"],
        ["wmctrl", "-a", "Firefox"]]


def test_linux_frontmost_asks_only_when_called(fake_proc):
    x = LinuxPlatform()
    assert fake_proc.calls == []
    fake_proc.on("xdotool", "getactivewindow", "getwindowname", out="notes.txt - gedit\n")
    fake_proc.on("xdotool", "getactivewindow", "getwindowclassname", out="Gedit\n")
    assert x.frontmost() == ("Gedit", "notes.txt - gedit")
    assert len(fake_proc.calls) == 2


def test_linux_system_actions(fake_proc, tmp_path):
    for program in ("nmcli", "gsettings", "notify-send", "loginctl", "xset", "systemctl",
                    "brightnessctl", "pkill"):
        fake_proc.on(program)
    fake_proc.on("nmcli", "radio", "wifi", out="enabled\n")
    fake_proc.on("gsettings", "get", out="'default'\n")
    x = LinuxPlatform()
    assert x.toggle("wifi") == "off" and x.toggle("dark_mode") == "on"
    for action in ("lock", "sleep_display", "restart", "shutdown"):
        x.power(action)
    x.brightness(10)
    x.brightness(-10)
    x.notify("Alfred", "Timer done")
    x.quit_app("spotify")
    x.set_wallpaper(str(tmp_path / "w.png"))
    scheme = ["org.gnome.desktop.interface", "color-scheme"]
    uri = (tmp_path / "w.png").resolve().as_uri()
    assert fake_proc.calls == [
        ["nmcli", "radio", "wifi"], ["nmcli", "radio", "wifi", "off"],
        ["gsettings", "get", *scheme], ["gsettings", "set", *scheme, "prefer-dark"],
        ["loginctl", "lock-session"], ["xset", "dpms", "force", "off"],
        ["systemctl", "reboot"], ["systemctl", "poweroff"],
        ["brightnessctl", "set", "10%+"], ["brightnessctl", "set", "10%-"],
        ["notify-send", "--app-name=Alfred", "Alfred", "Timer done"],
        ["pkill", "-i", "-x", "spotify"],
        ["gsettings", "set", "org.gnome.desktop.background", "picture-uri", uri],
        ["gsettings", "set", "org.gnome.desktop.background", "picture-uri-dark", uri]]
    fake_proc.on("pkill", code=1)
    with pytest.raises(PlatformError, match="vlc is not running"):
        x.quit_app("vlc")


def test_linux_open_app_url_and_kill(fake_proc, monkeypatch):
    killed = []
    monkeypatch.setattr(os, "kill", lambda pid, sig: killed.append(pid))
    fake_proc.on("xdg-settings", out="google-chrome.desktop\n")
    x = LinuxPlatform()
    fake_proc.missing.add("Visual Studio Code")
    assert x.open_app("firefox") == "firefox"
    assert x.open_app("Visual Studio Code") == "Visual Studio Code"
    x.open_url("https://example.com", "Chrome")
    assert fake_proc.spawned == [["firefox"], ["visual-studio-code"],
                                 ["google-chrome", "https://example.com"]]
    assert x.default_browser() == "Google Chrome"
    x.kill_process(77)
    assert killed == [77]
    monkeypatch.setattr(os, "kill", lambda pid, sig: (_ for _ in ()).throw(ProcessLookupError()))
    with pytest.raises(PlatformError, match="could not stop"):
        x.kill_process(78)


def test_linux_autostart_is_a_desktop_file(tmp_paths):
    x = LinuxPlatform()
    entry = Path.home() / ".config" / "autostart" / "alfred.desktop"
    assert x.autostart_enabled() is False
    x.set_autostart(True)
    text = entry.read_text(encoding="utf-8")
    assert f'Exec="{sys.executable}" "{paths.code_root() / "main.py"}"' in text
    assert "Terminal=false" in text and "\r" not in text and x.autostart_enabled() is True
    entry.with_name("jarvis.desktop").write_text("old", encoding="utf-8")
    x.set_autostart(False)
    assert not entry.exists() and not entry.with_name("jarvis.desktop").exists()
    x.set_autostart(False)                                   # already off: no error


def test_neither_backend_starts_a_thread_or_process_when_built(fake_proc):
    before = threading.active_count()
    WindowsPlatform(), LinuxPlatform()
    assert threading.active_count() == before and fake_proc.calls == []
    assert linux_mod.LinuxPlatform.on_frontmost_changed(LinuxPlatform(), print)() is None
