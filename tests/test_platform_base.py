"""BasePlatform defaults, the process-wide platform and the FakePlatform fixture."""
from __future__ import annotations

import importlib
import inspect
import sys
import types

import pytest

import alfred.platform as platform_mod
from alfred import AlfredError
from alfred.platform import Platform, PlatformError, get_platform, set_platform
from alfred.platform.base import BasePlatform

ACTIONS = [("open_app", ("Notes",)), ("quit_app", ("Notes",)), ("kill_process", (1,)),
           ("move_window", (1, 0, 0, 10, 10)), ("window_state", (1, "minimize")),
           ("set_volume", (10,)), ("set_output_muted", (True,)),
           ("set_media_volume", ("Spotify", 10)), ("power", ("lock",)), ("toggle", ("wifi",)),
           ("brightness", (1,)), ("set_wallpaper", ("a.png",)), ("notify", ("t", "x")),
           ("set_autostart", (True,)), ("register_hotkey", ("ctrl+space", lambda down: None))]


class Gui:
    """Stands in for pyautogui / pyperclip / send2trash; records every call."""
    def __init__(self) -> None:
        self.calls: list[tuple] = []
        self.clip = "before"

    def __getattr__(self, name: str):
        def record(*args, **kw):
            self.calls.append((name, args, kw))
            return (1920, 1080) if name == "size" else None
        return record

    def paste(self) -> str:
        return self.clip

    def copy(self, text: str) -> None:
        self.clip = text


@pytest.fixture
def gui(monkeypatch) -> Gui:
    g = Gui()
    for name in ("pyautogui", "pyperclip", "send2trash"):
        monkeypatch.setitem(sys.modules, name, g)
    return g


def test_platform_error_is_speakable():
    assert str(PlatformError()) == "That is not supported on this system."
    assert str(PlatformError("No.")) == "No." and issubclass(PlatformError, AlfredError)


def test_base_implements_every_protocol_member_with_the_same_signature():
    for name, member in vars(Platform).items():
        if name.startswith("_") or not callable(member):
            continue
        assert inspect.signature(getattr(BasePlatform, name)) == inspect.signature(member), name
    for attr in Platform.__annotations__:
        assert hasattr(BasePlatform, attr), attr


def test_queries_return_the_neutral_value():
    p = BasePlatform()
    assert p.name == "null" and p.page is None and p.ax is None and p.can_move_windows is False
    assert p.frontmost() == ("", "") and p.default_browser() == ""
    assert p.running_apps() == [] and p.windows() == [] and p.media_volumes() == {}
    assert p.get_volume() is None and p.mic_muted() is None and p.permissions() == {}
    assert p.focus_window("x") is False and p.autostart_enabled() is False
    assert p.frost(1, True) is False and p.set_app_icon("a.png") is False
    assert p.on_frontmost_changed(lambda app, title: None)() is None
    assert p.register_hotkey("", lambda down: None)() is None


@pytest.mark.parametrize("method,args", ACTIONS)
def test_actions_raise_platform_error(method, args):
    with pytest.raises(PlatformError):
        getattr(BasePlatform(), method)(*args)


def test_open_url_uses_webbrowser(monkeypatch):
    opened = []
    monkeypatch.setattr("webbrowser.open", lambda url: opened.append(url) or True)
    BasePlatform().open_url("https://example.com", "Safari")
    assert opened == ["https://example.com"]
    monkeypatch.setattr("webbrowser.open", lambda url: False)
    with pytest.raises(PlatformError, match="browser"):
        BasePlatform().open_url("https://example.com")


@pytest.mark.parametrize("system,opened,revealed", [
    ("darwin", ["open", "/t/a.txt"], ["open", "-R", "/t/a.txt"]),
    ("win32", ["explorer", "/t/a.txt"], ["explorer", "/select,/t/a.txt"]),
    ("linux", ["xdg-open", "/t/a.txt"], ["xdg-open", "/t"]),
])
def test_open_path_and_reveal_spawn_the_system_opener(monkeypatch, fake_proc, system, opened,
                                                      revealed):
    monkeypatch.setattr(sys, "platform", system)
    p = BasePlatform()
    p.open_path("/t/a.txt")
    p.reveal("/t/a.txt")
    assert fake_proc.spawned == [opened, revealed]


def test_open_path_reports_a_failed_launch(fake_proc, monkeypatch):
    monkeypatch.setattr(fake_proc, "spawn", lambda argv, **kw: 0)
    with pytest.raises(PlatformError, match="could not open"):
        BasePlatform().open_path("/t/a.txt")


def test_input_goes_through_pyautogui(gui, monkeypatch):
    p = BasePlatform()
    monkeypatch.setattr(sys, "platform", "darwin")
    p.hotkey("mod", "shift", "3")
    monkeypatch.setattr(sys, "platform", "linux")
    p.hotkey("mod", "c")
    p.press("enter")
    p.click(10, 20, "right", 2)
    p.scroll(-3)
    p.scroll(4, horizontal=True)
    assert p.screen_size() == (1920, 1080)
    assert gui.calls == [
        ("hotkey", ("command", "shift", "3"), {}), ("hotkey", ("ctrl", "c"), {}),
        ("press", ("enter",), {}),
        ("click", (), {"x": 10, "y": 20, "button": "right", "clicks": 2}),
        ("scroll", (-3,), {}), ("hscroll", (4,), {}), ("size", (), {})]


def test_paste_text_pastes_then_restores_the_clipboard(gui, monkeypatch):
    timers = []

    class Later:
        daemon = False

        def __init__(self, delay, fn) -> None:
            timers.append((delay, fn, self))

        def start(self) -> None:
            self.started = True
    monkeypatch.setattr("threading.Timer", Later)
    monkeypatch.setattr(sys, "platform", "linux")
    BasePlatform().paste_text("hello")
    assert gui.clip == "hello" and gui.calls == [("hotkey", ("ctrl", "v"), {})]
    delay, restore, timer = timers[0]
    assert timer.started and timer.daemon and delay <= 1.0
    restore()
    assert gui.clip == "before"


def test_gui_and_trash_failures_become_sentences(monkeypatch):
    broken = types.ModuleType("broken")           # has no hotkey, paste or send2trash
    for name in ("pyautogui", "pyperclip", "send2trash"):
        monkeypatch.setitem(sys.modules, name, broken)
    p = BasePlatform()
    with pytest.raises(PlatformError, match="keyboard or mouse"):
        p.press("a")
    with pytest.raises(PlatformError, match="clipboard"):
        p.paste_text("x")
    with pytest.raises(PlatformError, match="Trash"):
        p.trash("/t/a.txt")
    assert p.screen_size() == (0, 0)


def test_trash_uses_send2trash(gui):
    BasePlatform().trash("/t/a.txt")
    assert gui.calls == [("send2trash", ("/t/a.txt",), {})]


def test_get_platform_falls_back_to_base_and_is_process_wide(monkeypatch):
    monkeypatch.setattr(sys, "platform", "plan9")
    first = get_platform()
    assert type(first) is BasePlatform and get_platform() is first
    set_platform(None)
    assert get_platform() is not first


def test_get_platform_loads_the_os_backend_lazily(monkeypatch):
    class WindowsPlatform(BasePlatform):
        name = "windows"
    mod = types.ModuleType("alfred.platform.windows")
    mod.WindowsPlatform = WindowsPlatform
    monkeypatch.setitem(sys.modules, "alfred.platform.windows", mod)
    monkeypatch.setattr(sys, "platform", "win32")
    assert get_platform().name == "windows"


def test_get_platform_survives_a_broken_backend(monkeypatch):
    logged = []
    monkeypatch.setattr("alfred.log.get", lambda name: type("L", (), {
        "exception": staticmethod(lambda *a, **k: logged.append(a))})())

    def fail(name):
        raise RuntimeError("objc is broken")
    monkeypatch.setattr(importlib, "import_module", fail)
    monkeypatch.setattr(sys, "platform", "darwin")
    assert type(get_platform()) is BasePlatform and logged

    def missing(name):
        raise ModuleNotFoundError(name=name)
    logged.clear()
    set_platform(None)
    monkeypatch.setattr(importlib, "import_module", missing)
    assert type(get_platform()) is BasePlatform and logged == []   # not built yet: quiet


def test_fake_platform_records_and_answers(fake_platform):
    assert get_platform() is fake_platform and platform_mod._instance is fake_platform
    assert fake_platform.get_volume() == 50
    assert fake_platform.open_app("notes") == "notes"          # None answer echoes the argument
    assert fake_platform.set_volume(30) is None                 # actions do not raise in the fake
    assert fake_platform.frontmost() == ("Finder", "Desktop")
    fake_platform.answers["windows"] = [{"app": "Notes", "id": 1}]
    assert fake_platform.windows() == [{"app": "Notes", "id": 1}]
    assert fake_platform.called("set_volume") == [(30,)]
    assert [c[0] for c in fake_platform.calls] == ["get_volume", "open_app", "set_volume",
                                                   "frontmost", "windows"]
    assert fake_platform.name == "fake" and fake_platform.can_move_windows is True
    fake_platform.open_url("https://x.test", browser="chrome")  # keywords are recorded too
    assert fake_platform.called("open_url") == [("https://x.test", "chrome")]
    assert fake_platform.on_frontmost_changed(print)() is None  # an unsubscribe that can be called
    fake_platform.answers["set_volume"] = PlatformError()
    with pytest.raises(PlatformError, match="not supported"):
        fake_platform.set_volume(10)
