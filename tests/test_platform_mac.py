"""MacPlatform against fakes: no real osascript, no pyobjc, no system framework."""
from __future__ import annotations

import ast
import os
import plistlib
import sys
import types
from pathlib import Path

import pytest

from alfred import paths, proc
from alfred.platform import PlatformError
from alfred.platform import mac

NS = types.SimpleNamespace
REAL_MOD = mac._mod
EVIL = 'x" & (do shell script "rm -rf ~") & "'


class App:
    def __init__(self, name: str, pid: int = 7, policy: int = 0, quits: bool = True) -> None:
        self.name, self.pid, self.policy, self.quits = name, pid, policy, quits
        self.terminated = self.activated = False

    def localizedName(self) -> str:
        return self.name

    def processIdentifier(self) -> int:
        return self.pid

    def activationPolicy(self) -> int:
        return self.policy

    def terminate(self) -> bool:
        self.terminated = True
        return self.quits

    def activateWithOptions_(self, options: int) -> bool:
        self.activated = True
        return True


class Center:
    def __init__(self) -> None:
        self.blocks: dict[object, tuple] = {}

    def addObserverForName_object_queue_usingBlock_(self, name, obj, queue, block):
        token = object()
        self.blocks[token] = (name, block)
        return token

    def removeObserver_(self, token) -> None:
        del self.blocks[token]


class Workspace:
    def __init__(self) -> None:
        self.apps = [App("Safari", 7), App("Notes", 8), App("helperd", 9, policy=2)]
        self.center = Center()
        self.wallpapers: list[tuple] = []
        self.wallpaper_ok = True

    def frontmostApplication(self) -> App:
        return self.apps[0]

    def runningApplications(self) -> list[App]:
        return self.apps

    def notificationCenter(self) -> Center:
        return self.center

    def URLForApplicationToOpenURL_(self, url):
        return NS(path=lambda: "/Applications/Brave Browser.app")

    def setDesktopImageURL_forScreen_options_error_(self, url, screen, options, error):
        self.wallpapers.append((url, screen))
        return (self.wallpaper_ok, None)


class World:
    """Everything mac.py may reach outside proc: pyobjc modules, frameworks, psutil."""
    def __init__(self) -> None:
        self.ws = Workspace()
        self.libs: dict[str, object] = {}
        self.names: set[str] = set()
        self.icon: list = []
        nsapp = NS(performSelectorOnMainThread_withObject_waitUntilDone_=(
            lambda sel, image, wait: self.icon.append((sel, image, wait))))
        self.mods: dict[str, object] = {
            "AppKit": NS(
                NSWorkspace=NS(sharedWorkspace=lambda: self.ws),
                NSScreen=NS(screens=lambda: ["screen1", "screen2"]),
                NSColor=NS(clearColor=lambda: "clear"),
                NSImage=NS(alloc=lambda: NS(initWithContentsOfFile_=(
                    lambda p: None if "missing" in p else f"image:{p}"))),
                NSApplication=NS(sharedApplication=lambda: nsapp)),
            "Foundation": NS(NSURL=NS(URLWithString_=lambda s: s, fileURLWithPath_=lambda s: s)),
            "Quartz": NS(
                kCGWindowListOptionOnScreenOnly=1, kCGWindowListExcludeDesktopElements=16,
                CGWindowListCopyWindowInfo=lambda opts, rel: [
                    {"kCGWindowOwnerPID": 7, "kCGWindowLayer": 25, "kCGWindowName": "menu"},
                    {"kCGWindowOwnerPID": 7, "kCGWindowLayer": 0, "kCGWindowName": "Apple"}]),
        }

    def mod(self, name: str):
        if name not in self.mods:
            raise PlatformError("The macOS support libraries are not installed.")
        return self.mods[name]

    def cdll(self, path: str):
        if path not in self.libs:
            raise OSError(f"no fake for {path}")
        return self.libs[path]


@pytest.fixture(autouse=True)
def world(monkeypatch: pytest.MonkeyPatch) -> World:
    w = World()
    monkeypatch.setattr(mac, "_mod", w.mod)
    monkeypatch.setattr(mac, "_cdll", w.cdll)
    monkeypatch.setattr(mac, "_process_names", lambda: w.names)
    # The drivers belong to another package; absent unless a test supplies one.
    monkeypatch.setitem(sys.modules, "alfred.platform.mac_page", None)
    monkeypatch.setitem(sys.modules, "alfred.platform.mac_ax", None)
    return w


@pytest.fixture
def p() -> mac.MacPlatform:
    return mac.MacPlatform()


def scripts(fake_proc) -> list[str]:
    return [kw.get("input") or "" for kw in fake_proc.kw]


# ---- import and construction ----
def test_module_top_level_imports_are_portable() -> None:
    tree = ast.parse(Path(mac.__file__).read_text(encoding="utf-8"))
    top = set()
    for node in tree.body:
        if isinstance(node, ast.Import):
            top |= {a.name.split(".")[0] for a in node.names}
        elif isinstance(node, ast.ImportFrom):
            top.add((node.module or "").split(".")[0])
    assert top <= {"__future__", "ctypes", "os", "re", "sys", "pathlib", "typing", "alfred"}


def test_works_without_pyobjc(monkeypatch: pytest.MonkeyPatch, fake_proc) -> None:
    monkeypatch.setattr(mac, "_mod", REAL_MOD)          # the real importer, nothing to find
    for name in ("objc", "AppKit", "Foundation", "Quartz",
                 "alfred.platform.mac_page", "alfred.platform.mac_ax"):
        monkeypatch.setitem(sys.modules, name, None)
    monkeypatch.setattr(mac, "_cdll", lambda path: (_ for _ in ()).throw(OSError("no dylib")))
    plat = mac.MacPlatform()
    assert plat.name == "mac" and plat.page is None and plat.ax is None
    assert plat.can_move_windows is False
    assert plat.frontmost() == ("", "") and plat.running_apps() == []
    assert plat.default_browser() == "" and plat.mic_muted() is None
    assert plat.frost(1, True) is False and plat.set_app_icon("a.png") is False
    assert plat.on_frontmost_changed(lambda a, t: None)() is None
    assert plat.permissions()["accessibility"] is False
    with pytest.raises(PlatformError, match="not installed"):
        plat.quit_app("Notes")
    with pytest.raises(PlatformError, match="not available"):
        plat.register_hotkey("ctrl+space", lambda down: None)
    assert fake_proc.calls == [] and fake_proc.spawned == []


def test_drivers_attached_when_importable(monkeypatch: pytest.MonkeyPatch) -> None:
    calls: list[tuple] = []
    ax = types.ModuleType("alfred.platform.mac_ax")
    ax.list_windows = lambda: [{"app": "Notes", "title": "Shopping", "id": 3,
                                "x": 0, "y": 0, "w": 5, "h": 5}]
    ax.move_window = lambda *a: calls.append(("move", a))

    def set_window_state(wid, state):
        raise RuntimeError("Accessibility is switched off.")
    ax.set_window_state = set_window_state
    page = types.ModuleType("alfred.platform.mac_page")
    monkeypatch.setitem(sys.modules, "alfred.platform.mac_ax", ax)
    monkeypatch.setitem(sys.modules, "alfred.platform.mac_page", page)
    plat = mac.MacPlatform()
    assert plat.ax is ax and plat.page is page and plat.can_move_windows is True
    assert plat.windows()[0]["title"] == "Shopping"
    plat.move_window(3, 1, 2, 30, 40)
    assert calls == [("move", (3, 1, 2, 30, 40))]
    with pytest.raises(PlatformError, match="Accessibility is switched off"):
        plat.window_state(3, "minimize")


def test_windows_without_driver(p, world) -> None:
    assert p.windows() == [] and p.can_move_windows is False
    with pytest.raises(PlatformError):
        p.move_window(1, 0, 0, 1, 1)
    assert p.focus_window("notes") is True and world.ws.apps[1].activated
    assert p.focus_window("nothing like it") is False and p.focus_window(" ") is False


# ---- frontmost ----
def test_frontmost_is_native(p, fake_proc) -> None:
    assert p.frontmost() == ("Safari", "Apple")
    assert p.default_browser() == "Brave Browser"
    assert p.running_apps() == ["Safari", "Notes"]          # background helpers left out
    assert fake_proc.calls == []


def test_frontmost_change_arrives_as_callback(p, world, fake_proc) -> None:
    seen: list[tuple[str, str]] = []
    stop = p.on_frontmost_changed(lambda app, title: seen.append((app, title)))
    (name, block), = world.ws.center.blocks.values()
    assert name == "NSWorkspaceDidActivateApplicationNotification"
    block(NS(userInfo=lambda: {"NSWorkspaceApplicationKey": App("Notes", 99)}))
    assert seen == [("Notes", "")]
    block(NS(userInfo=lambda: {}))                           # a bad note is swallowed
    stop()
    assert world.ws.center.blocks == {} and fake_proc.calls == []


def test_listener_error_does_not_reach_appkit(p, world) -> None:
    p.on_frontmost_changed(lambda app, title: 1 / 0)
    (_, block), = world.ws.center.blocks.values()
    block(NS(userInfo=lambda: {"NSWorkspaceApplicationKey": App("Notes")}))


# ---- opening things ----
@pytest.mark.parametrize("spoken, real", [
    ("zoom", "zoom.us"), ("VSCode", "Visual Studio Code"), ("code", "Visual Studio Code"),
    ("Settings", "System Settings"), ("task manager", "Activity Monitor"), ("Notes", "Notes")])
def test_open_app_alias(p, fake_proc, spoken: str, real: str) -> None:
    fake_proc.on("open", "-a")
    assert p.open_app(spoken) == real
    assert fake_proc.calls == [["open", "-a", real]]


def test_open_app_alias_is_exact(p, fake_proc) -> None:
    fake_proc.on("open", "-a")
    assert p.open_app("Xcode") == "Xcode"


def test_open_app_falls_back_to_shortest_spotlight_match(p, fake_proc) -> None:
    fake_proc.on("open", "-a", code=1)
    fake_proc.on("mdfind", out="/Applications/Affinity Photo 2 Helper.app\n"
                               "/Users/x/affinity-notes.txt\n/Applications/Affinity Photo 2.app\n")
    fake_proc.on("open", "/Applications/Affinity Photo 2.app")
    assert p.open_app("affinity") == "Affinity Photo 2"
    assert fake_proc.calls == [["open", "-a", "affinity"], ["mdfind", "-name", "affinity"],
                               ["open", "/Applications/Affinity Photo 2.app"]]


def test_open_app_not_found(p, fake_proc) -> None:
    fake_proc.on("open", "-a", code=1)
    fake_proc.on("mdfind", out="")
    with pytest.raises(PlatformError, match="could not find an app called Nope"):
        p.open_app("Nope")
    calls = len(fake_proc.calls)
    for bad in ("", "  ", "-R", "/bin/sh", "../x.app"):
        with pytest.raises(PlatformError):
            p.open_app(bad)
    assert len(fake_proc.calls) == calls


def test_open_url(p, fake_proc) -> None:
    fake_proc.on("open")
    p.open_url("https://example.com/?q=a&b")
    p.open_url("https://example.com", "chrome")
    assert fake_proc.calls == [["open", "https://example.com/?q=a&b"],
                               ["open", "-a", "Google Chrome", "https://example.com"]]
    fake_proc.on("open", "-a", "Netscape", code=1)
    with pytest.raises(PlatformError, match="could not open Netscape"):
        p.open_url("https://example.com", "Netscape")
    calls = len(fake_proc.calls)
    for bad in ("", "-a Calculator", "~/evil.command", "/tmp/evil.command", "example.com",
                "file:///tmp/evil.command", "FILE:/tmp/x"):
        with pytest.raises(PlatformError, match="not a web address"):
            p.open_url(bad)
    assert len(fake_proc.calls) == calls                     # refused before any process
    p.open_url("steam://install/440")
    assert fake_proc.calls[-1] == ["open", "steam://install/440"]


def test_reveal_and_open_path(p, fake_proc) -> None:
    p.reveal("/tmp/a b.txt")
    p.open_path("/tmp/a b.txt")
    assert fake_proc.spawned == [["open", "-R", "/tmp/a b.txt"], ["open", "/tmp/a b.txt"]]


def test_quit_app_never_launches(p, world, fake_proc) -> None:
    p.quit_app("notes")
    assert world.ws.apps[1].terminated and not world.ws.apps[0].terminated
    world.ws.apps.append(App(""))                            # a nameless app is nobody's match
    for missing in ("Mail", ""):
        with pytest.raises(PlatformError, match="is not running"):
            p.quit_app(missing)
    assert not world.ws.apps[-1].terminated
    world.ws.apps.append(App("Stuck", quits=False))
    with pytest.raises(PlatformError, match="could not quit Stuck"):
        p.quit_app("Stuck")
    assert fake_proc.calls == []


def test_kill_process(p, monkeypatch: pytest.MonkeyPatch) -> None:
    sent: list[tuple[int, int]] = []
    monkeypatch.setattr(os, "kill", lambda pid, sig: sent.append((pid, sig)))
    p.kill_process(4321)
    assert sent == [(4321, 15)]
    for pid in (0, 1, -1, os.getpid()):
        with pytest.raises(PlatformError, match="will not stop"):
            p.kill_process(pid)

    def gone(pid, sig):
        raise ProcessLookupError()
    monkeypatch.setattr(os, "kill", gone)
    with pytest.raises(PlatformError, match="could not stop process 4321"):
        p.kill_process(4321)
    assert len(sent) == 1


# ---- sound ----
def test_volume(p, fake_proc) -> None:
    fake_proc.on("osascript", "-", out="37\n")
    assert p.get_volume() == 37
    p.set_volume(140)
    assert fake_proc.calls == [["osascript", "-"], ["osascript", "-", "100"]]
    assert "item 1 of argv" in scripts(fake_proc)[1] and "100" not in scripts(fake_proc)[1]
    fake_proc.on("osascript", "-", out="missing value\n")
    assert p.get_volume() is None
    fake_proc.on("osascript", "-", code=1, err="boom")
    assert p.get_volume() is None
    with pytest.raises(PlatformError, match="could not change the volume"):
        p.set_volume(10)


def test_unmute_really_unmutes(p, fake_proc) -> None:
    fake_proc.on("osascript", "-")
    p.set_output_muted(True)
    p.set_output_muted(False)
    assert fake_proc.calls == [["osascript", "-", "true"], ["osascript", "-", "false"]]
    script = scripts(fake_proc)[1]
    assert scripts(fake_proc)[0] == script                   # one script, the argument decides
    assert 'output muted ((item 1 of argv) is "true")' in script
    assert "with output muted" not in script                 # the legacy mute-only command


def core_audio(device: int, mute: int | None, volume: float | None):
    answers = {b"dIn ": device, b"mute": mute, b"volm": volume}

    def get(obj, addr, qsize, qual, size, value) -> int:
        answer = answers[addr._obj[0].to_bytes(4, "big")]
        if answer is None:
            return 2003332927                                # kAudioHardwareUnknownPropertyError
        value._obj.value = answer
        return 0
    return NS(AudioObjectGetPropertyData=get)


@pytest.mark.parametrize("device, mute, volume, expected", [
    (55, 0, 0.8, False), (55, 1, 0.8, True), (55, None, 0.0, True), (55, None, 0.5, False),
    (55, 0, None, False), (55, None, None, None), (0, 0, 0.5, None)])
def test_mic_muted_reads_coreaudio(p, world, fake_proc, device, mute, volume, expected) -> None:
    world.libs[mac._COREAUDIO] = core_audio(device, mute, volume)
    assert p.mic_muted() is expected
    assert fake_proc.calls == [] and fake_proc.spawned == []


def test_mic_muted_unknown_without_coreaudio(p, fake_proc) -> None:
    assert p.mic_muted() is None and fake_proc.calls == []


def test_ducking_spawns_nothing_without_a_player(p, world, fake_proc) -> None:
    world.names = {"Finder", "Safari"}
    assert p.media_volumes() == {}
    p.set_media_volume("Spotify", 30)                        # would launch Spotify otherwise
    p.set_media_volume("music", 30)
    assert fake_proc.calls == [] and fake_proc.spawned == []


def test_media_volume_only_for_running_players(p, world, fake_proc) -> None:
    world.names = {"Spotify", "Finder"}
    fake_proc.on("osascript", "-", out="80\n")
    assert p.media_volumes() == {"Spotify": 80}
    p.set_media_volume("spotify", 24)
    assert fake_proc.calls == [["osascript", "-"], ["osascript", "-", "24"]]
    assert scripts(fake_proc)[0] == 'tell application "Spotify" to get sound volume'
    assert 'tell application "Spotify" to set sound volume to (item 1 of argv' in \
        scripts(fake_proc)[1]
    with pytest.raises(PlatformError, match="cannot set the volume of VLC"):
        p.set_media_volume("VLC", 10)
    fake_proc.on("osascript", "-", code=1, err="boom")
    assert p.media_volumes() == {}
    with pytest.raises(PlatformError, match="could not change the Spotify volume"):
        p.set_media_volume("Spotify", 10)


def test_media_volumes_survives_psutil_failure(p, monkeypatch, fake_proc) -> None:
    monkeypatch.setattr(mac, "_process_names", lambda: 1 / 0)
    assert p.media_volumes() == {} and fake_proc.calls == []


# ---- system ----
def test_lock_uses_the_real_lock(p, world, fake_proc) -> None:
    world.libs[mac._LOGIN] = NS(SACLockScreenImmediate=lambda: 0)
    p.power("lock")
    assert fake_proc.calls == []                             # not `pmset displaysleepnow`


def test_lock_falls_back_to_the_shortcut(p, fake_proc) -> None:
    fake_proc.on("osascript", "-")
    p.power("lock")
    assert fake_proc.calls == [["osascript", "-"]]
    assert "control down, command down" in scripts(fake_proc)[0]
    fake_proc.on("osascript", "-", code=1, err="execution error: Not allowed (-1743)")
    with pytest.raises(PlatformError, match="has not allowed me"):
        p.power("lock")


def test_power(p, fake_proc) -> None:
    fake_proc.on("pmset", "displaysleepnow")
    fake_proc.on("osascript", "-")
    p.power("sleep_display")
    p.power("restart")
    p.power("shutdown")
    assert fake_proc.calls == [["pmset", "displaysleepnow"], ["osascript", "-"],
                               ["osascript", "-"]]
    assert scripts(fake_proc)[1:] == ['tell application "System Events" to restart',
                                      'tell application "System Events" to shut down']
    with pytest.raises(PlatformError, match="not supported"):
        p.power("hibernate")
    fake_proc.on("pmset", code=1)
    with pytest.raises(PlatformError, match="could not sleep the display"):
        p.power("sleep_display")


PORTS = ("Hardware Port: Ethernet\nDevice: en0\n\nHardware Port: Wi-Fi\nDevice: en1\n"
         "Ethernet Address: aa:bb\n")


@pytest.mark.parametrize("state, new", [("On", "off"), ("Off", "on")])
def test_toggle_wifi(p, fake_proc, state: str, new: str) -> None:
    fake_proc.on("networksetup", "-listallhardwareports", out=PORTS)
    fake_proc.on("networksetup", "-getairportpower", out=f"Wi-Fi Power (en1): {state}\n")
    fake_proc.on("networksetup", "-setairportpower")
    assert p.toggle("wifi") == new
    assert fake_proc.calls == [["networksetup", "-listallhardwareports"],
                               ["networksetup", "-getairportpower", "en1"],
                               ["networksetup", "-setairportpower", "en1", new]]


def test_toggle_wifi_failure_and_default_device(p, fake_proc) -> None:
    fake_proc.on("networksetup", "-listallhardwareports", out="")
    fake_proc.on("networksetup", "-getairportpower", "en0", code=1)
    with pytest.raises(PlatformError, match="could not switch Wi-Fi"):
        p.toggle("wifi")
    with pytest.raises(PlatformError, match="not supported"):
        p.toggle("bluetooth")


def test_toggle_dark_mode(p, fake_proc) -> None:
    fake_proc.on("osascript", "-", out="true\n")
    assert p.toggle("dark_mode") == "on"
    fake_proc.on("osascript", "-", out="false\n")
    assert p.toggle("dark_mode") == "off"
    assert "set dark mode to not dark mode" in scripts(fake_proc)[0]


def test_brightness_key_codes(p, fake_proc) -> None:
    fake_proc.on("osascript", "-")
    p.brightness(1)
    p.brightness(-25)
    p.brightness(0)
    assert fake_proc.calls == [["osascript", "-", "144", "1"], ["osascript", "-", "145", "4"]]


def test_set_wallpaper(p, world, tmp_path: Path, fake_proc) -> None:
    picture = tmp_path / "wall.png"
    picture.write_bytes(b"png")
    p.set_wallpaper(str(picture))
    assert world.ws.wallpapers == [(str(picture), "screen1"), (str(picture), "screen2")]
    world.ws.wallpaper_ok = False
    with pytest.raises(PlatformError, match="could not set the wallpaper"):
        p.set_wallpaper(str(picture))
    with pytest.raises(PlatformError, match="could not find that picture"):
        p.set_wallpaper(str(tmp_path / "none.png"))
    assert fake_proc.calls == []


def test_user_text_is_never_part_of_a_script(p, world, fake_proc) -> None:
    fake_proc.on("osascript", "-")
    p.notify(EVIL, EVIL + " body")
    assert fake_proc.calls == [["osascript", "-", EVIL, EVIL + " body"]]
    world.names = set(mac._PLAYERS)
    with pytest.raises(PlatformError):
        p.set_media_volume(EVIL, 5)
    p.set_volume(5)
    p.set_output_muted(True)
    p.brightness(3)
    for script in scripts(fake_proc):
        assert "do shell script" not in script and "rm -rf" not in script
    fake_proc.on("osascript", "-", code=1, err="boom")
    with pytest.raises(PlatformError, match="could not show a notification"):
        p.notify("t", "x")


# ---- autostart ----
def test_autostart_plist(p, fake_proc, monkeypatch: pytest.MonkeyPatch) -> None:
    agent = Path.home() / "Library" / "LaunchAgents" / "com.alfred.assistant.plist"
    legacy = agent.with_name("com.jarvis.assistant.plist")
    legacy.parent.mkdir(parents=True)
    legacy.write_text("old")
    assert p.autostart_enabled() is False
    p.set_autostart(True)
    assert p.autostart_enabled() is True and not legacy.exists()
    plist = plistlib.loads(agent.read_bytes())
    root = paths.code_root()
    assert plist["Label"] == "com.alfred.assistant" and plist["RunAtLoad"] is True
    assert plist["WorkingDirectory"] == str(root)
    assert plist["ProgramArguments"] == [sys.executable, str(root / "main.py")]
    env = plist["EnvironmentVariables"]
    assert env["LANG"] == "en_US.UTF-8" and env["PATH"]
    assert env["ALFRED_ROOT"] == str(paths.data_root())
    assert plist["StandardOutPath"] == plist["StandardErrorPath"]
    assert fake_proc.calls == []            # enabling must not start a second copy now

    fake_proc.on("launchctl", "bootout", code=3)             # "not loaded" is not an error
    monkeypatch.delenv("XPC_SERVICE_NAME", raising=False)
    p.set_autostart(False)
    assert p.autostart_enabled() is False
    assert fake_proc.calls == [["launchctl", "bootout",
                                f"gui/{os.getuid()}/com.alfred.assistant"]]
    p.set_autostart(False)                                   # idempotent


def test_autostart_off_does_not_kill_itself(p, fake_proc, monkeypatch) -> None:
    p.set_autostart(True)
    monkeypatch.setenv("XPC_SERVICE_NAME", "com.alfred.assistant")
    p.set_autostart(False)
    assert p.autostart_enabled() is False and fake_proc.calls == []


def test_autostart_write_failure_is_a_sentence(p, monkeypatch: pytest.MonkeyPatch) -> None:
    def fail(path, text):
        raise PermissionError("read-only")
    monkeypatch.setattr(mac.store, "atomic_write_text", fail)
    with pytest.raises(PlatformError, match="start at login"):
        p.set_autostart(True)


# ---- frost and icon ----
def test_frost_recipe(p, world) -> None:
    done: list = []
    window = NS(setOpaque_=lambda v: done.append(("opaque", v)),
                setBackgroundColor_=lambda c: done.append(("bg", c)), windowNumber=lambda: 42)
    world.mods["objc"] = NS(objc_object=lambda c_void_p: NS(window=lambda: window))
    world.libs[mac._COREGRAPHICS] = NS(
        CGSDefaultConnectionForThread=lambda: 9,
        CGSSetWindowBackgroundBlurRadius=lambda conn, num, radius: done.append(
            (conn, num, radius)) or 0)
    assert p.frost(1234, True) is True
    assert done == [("opaque", False), ("bg", "clear"), (9, 42, 30)]
    assert p.frost(1234, False) is True and done[-1] == (9, 42, 0)


def test_frost_failure_is_false(p, world) -> None:
    assert p.frost(1234, True) is False                      # no objc at all
    world.mods["objc"] = NS(objc_object=lambda c_void_p: NS(window=lambda: None))
    assert p.frost(1234, True) is False                      # view not in a window yet


def test_set_app_icon_on_main_thread(p, world) -> None:
    assert p.set_app_icon("/x/bat.png") is True
    assert world.icon == [("setApplicationIconImage:", "image:/x/bat.png", False)]
    assert p.set_app_icon("/x/missing.png") is False and len(world.icon) == 1


# ---- hotkey ----
class Carbon:
    """Records the Carbon calls; fire() plays an event back into the installed handler."""
    def __init__(self, register_status: int = 0) -> None:
        self.log: list[tuple] = []
        self.handlers: list = []
        self.GetApplicationEventTarget = lambda: 77
        self.GetEventKind = lambda event: event[0]

        def parameter(event, name, kind, actual_kind, size, actual_size, out) -> int:
            out._obj.signature, out._obj.id = int.from_bytes(b"ALFD", "big"), event[1]
            return 0
        self.GetEventParameter = parameter

        def install(target, handler, count, kinds, data, ref) -> int:
            self.handlers.append(handler)
            self.log.append(("install", target, count, list(kinds._obj)))
            return 0
        self.InstallEventHandler = install

        def register(key, mods, hotkey_id, target, options, ref) -> int:
            self.log.append(("register", key, mods, hotkey_id.signature, hotkey_id.id))
            return register_status
        self.RegisterEventHotKey = register
        self.UnregisterEventHotKey = lambda ref: self.log.append(("unregister",)) or 0
        self.RemoveEventHandler = lambda ref: self.log.append(("remove",)) or 0

    def fire(self, kind: int, ident: int) -> None:
        """As Carbon does: newest handler first, stop at the first that handles it."""
        for handler in reversed(self.handlers):
            if handler(None, (kind, ident), None) == 0:
                return


def test_hotkey_press_and_release(p, world, monkeypatch: pytest.MonkeyPatch) -> None:
    carbon = Carbon()
    world.libs[mac._CARBON] = carbon
    # The fake event is a tuple, not a pointer: let the C callback type pass it through.
    monkeypatch.setattr(mac.ctypes, "CFUNCTYPE", lambda *types_: (lambda fn: fn))
    seen: list[bool] = []
    stop = p.register_hotkey("Ctrl+Shift+Space", seen.append)
    keyb = int.from_bytes(b"keyb", "big")
    assert carbon.log == [("install", 77, 2, [keyb, 5, keyb, 6]),
                          ("register", 49, 0x1200, int.from_bytes(b"ALFD", "big"), 1)]
    carbon.fire(5, 1)
    carbon.fire(6, 1)
    carbon.fire(5, 99)                                       # someone else's hotkey
    assert seen == [True, False]
    other: list[bool] = []
    p.register_hotkey("cmd+f5", other.append)
    assert carbon.log[-1] == ("register", 96, 0x100, int.from_bytes(b"ALFD", "big"), 2)
    carbon.fire(5, 2)
    assert other == [True] and seen == [True, False]
    stop()
    stop()                                                   # second call does nothing
    assert carbon.log.count(("unregister",)) == 1 and carbon.log.count(("remove",)) == 1


def test_hotkey_listener_error_is_contained(p, world, monkeypatch) -> None:
    carbon = Carbon()
    world.libs[mac._CARBON] = carbon
    monkeypatch.setattr(mac.ctypes, "CFUNCTYPE", lambda *types_: (lambda fn: fn))
    p.register_hotkey("f4", lambda down: 1 / 0)
    carbon.fire(5, 1)


def test_hotkey_refusals(p, world, monkeypatch: pytest.MonkeyPatch) -> None:
    assert p.register_hotkey("", lambda down: None)() is None        # no combo: no-op
    for combo in ("ctrl+nosuchkey", "hyper+a", "ctrl"):
        with pytest.raises(PlatformError, match="do not know the hotkey"):
            p.register_hotkey(combo, lambda down: None)
    with pytest.raises(PlatformError, match="not available"):         # Carbon missing
        p.register_hotkey("ctrl+space", lambda down: None)
    carbon = Carbon(register_status=-9878)                            # eventHotKeyExistsErr
    world.libs[mac._CARBON] = carbon
    monkeypatch.setattr(mac.ctypes, "CFUNCTYPE", lambda *types_: (lambda fn: fn))
    with pytest.raises(PlatformError, match="already taken"):
        p.register_hotkey("ctrl+space", lambda down: None)
    assert carbon.log[-1] == ("remove",)


def test_hotkey_struct_layout() -> None:
    assert mac.ctypes.sizeof(mac._HotKeyID) == 8


# ---- permissions ----
def test_permissions(p, world) -> None:
    world.libs[mac._APPSERVICES] = NS(AXIsProcessTrusted=lambda: True)
    world.libs[mac._CORESERVICES] = NS(
        AECreateDesc=lambda *a: 0, AEDisposeDesc=lambda d: 0,
        AEDeterminePermissionToAutomateTarget=lambda desc, a, b, ask: -1743)
    status = {"soun": 3, "vide": 2}
    device = NS(authorizationStatusForMediaType_=lambda kind: status[kind])
    world.mods["objc"] = NS(loadBundle=lambda *a, **kw: None, lookUpClass=lambda name: device)
    assert p.permissions() == {"accessibility": True, "automation": False,
                               "microphone": True, "camera": False}


def test_permissions_unknown(p) -> None:
    assert p.permissions() == {"accessibility": False, "automation": True,
                               "microphone": True, "camera": True}


def test_no_test_touched_a_real_process(fake_proc) -> None:
    assert proc._backend is fake_proc


def test_two_hotkeys_do_not_swallow_each_other(p, world, monkeypatch) -> None:
    carbon = Carbon()
    world.libs[mac._CARBON] = carbon
    monkeypatch.setattr(mac.ctypes, "CFUNCTYPE", lambda *types_: (lambda fn: fn))
    first: list[bool] = []
    second: list[bool] = []
    p.register_hotkey("ctrl+space", first.append)
    p.register_hotkey("f5", second.append)
    carbon.fire(5, 1)                       # the newer handler must pass this one on
    carbon.fire(5, 2)
    assert first == [True] and second == [True]
    assert carbon.handlers[1](None, (5, 1), None) == -9874   # eventNotHandledErr
