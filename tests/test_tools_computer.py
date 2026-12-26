from __future__ import annotations

import sys
import types
from pathlib import Path

import pytest

import alfred.tools.computer as computer
from alfred import store
from alfred.bus import ConfirmRequested, SetMuted
from alfred.platform import PlatformError
from alfred.tools.computer import _detect_action, _frame, _suggest

# The action list of the legacy computer_settings declaration, verbatim.
LEGACY_ACTIONS = [a.strip() for a in (
    "volume_up | volume_down | volume_set | mute | mute_mic | unmute_mic | toggle_mic | "
    "brightness_up | brightness_down | sleep_display | pause_video | close_app | close_window | "
    "full_screen | minimize | maximize | snap_left | snap_right | switch_window | show_desktop | "
    "task_manager | focus_search | refresh_page | close_tab | new_tab | next_tab | prev_tab | "
    "go_back | go_forward | zoom_in | zoom_out | zoom_reset | find_on_page | scroll_up | "
    "scroll_down | scroll_top | scroll_bottom | page_up | page_down | copy | paste | cut | undo | "
    "redo | select_all | save | enter | escape | press_key | type_text | screenshot | "
    "lock_screen | open_settings | file_explorer | open_run | dark_mode | toggle_wifi | restart | "
    "shutdown").split("|")]
GATED = ("restart", "shutdown", "toggle_wifi")
MIC = ("mute_mic", "unmute_mic", "toggle_mic")
VALUES = {"volume_set": "30", "press_key": "f5", "type_text": "hello"}
WINDOW = {"app": "Finder", "title": "Desktop", "x": 10, "y": 20, "w": 800, "h": 600, "id": "7:0"}


class FakeVision:
    def __init__(self, hits=()):
        self.hits = list(hits)

    def screen(self, monitor: int = 1):
        return types.SimpleNamespace(jpeg=b"JPEG", note="", context="")

    def ocr(self, jpeg: bytes):
        return self.hits


@pytest.mark.parametrize("name", ["computer_settings", "computer_control", "window_manager",
                                  "open_app"])
def test_schema_parity(name, assert_matches_legacy):
    assert_matches_legacy(name)


# ---- computer_settings ------------------------------------------------------
@pytest.mark.parametrize("mac", [False, True])
@pytest.mark.parametrize("action", [a for a in LEGACY_ACTIONS if a not in GATED + MIC])
def test_every_legacy_action_reaches_the_platform(action, mac, call_tool, fake_platform):
    if mac:
        fake_platform.name = "mac"
    fake_platform.answers["windows"] = [WINDOW]
    out = call_tool("computer_settings", action=action, value=VALUES.get(action))
    assert "could not match" not in out and "failed" not in out and "not supported" not in out
    used = [c for c in fake_platform.calls if c[0] not in ("frontmost", "windows", "get_volume",
                                                           "screen_size")]
    assert used, action


def test_declared_actions_cover_the_legacy_list():
    from alfred.tools import registry
    text = registry.get("computer_settings").params["action"]["description"]
    assert all(f" {a} " in f" {text} " for a in LEGACY_ACTIONS)


@pytest.mark.parametrize("action,call", [("restart", ("power", ("restart",))),
                                         ("shutdown", ("power", ("shutdown",))),
                                         ("toggle_wifi", ("toggle", ("wifi",)))])
def test_gated_actions_wait_for_the_click(action, call, call_tool, fake_platform, fake_bus,
                                          confirm, fake_session):
    asked = []
    fake_bus.subscribe(ConfirmRequested, asked.append)
    out = call_tool("computer_settings", action=action)
    assert out.startswith("[CONFIRMATION_PENDING]")
    assert fake_platform.calls == []
    assert "10 seconds" not in asked[0].detail
    confirm.resolve(action, True)
    assert fake_platform.calls == [call]
    assert fake_session.said


def test_gated_action_declined_never_runs(call_tool, fake_platform, confirm):
    call_tool("computer_settings", action="shutdown")
    confirm.resolve("shutdown", False)
    assert fake_platform.calls == []


def test_ten_second_promise_only_on_windows(call_tool, fake_platform, fake_bus):
    asked = []
    fake_bus.subscribe(ConfirmRequested, asked.append)
    fake_platform.name = "windows"
    call_tool("computer_settings", action="restart")
    assert asked[0].title == "Restart this computer"
    assert asked[0].detail.endswith("restarts in 10 seconds.")


def test_mute_and_unmute_differ(call_tool, fake_platform):
    call_tool("computer_settings", action="mute")
    call_tool("computer_settings", action="unmute")
    assert fake_platform.called("set_output_muted") == [(True,), (False,)]
    assert store.undo() == "Sound muted again."
    assert fake_platform.called("set_output_muted")[-1] == (True,)


def test_mic_mute_goes_through_the_app(call_tool, fake_platform, fake_bus):
    seen = []
    fake_bus.subscribe(SetMuted, lambda e: seen.append(e.muted))
    assert call_tool("computer_settings", action="mute_mic") == "Microphone muted."
    assert call_tool("computer_settings", description="unmute my mic") == "Microphone unmuted."
    assert call_tool("computer_settings", action="toggle_mic") == "Microphone muted."
    assert seen == [True, False, True]
    assert fake_platform.calls == []


def test_volume_set_is_absolute_and_undo_restores(call_tool, fake_platform):
    assert call_tool("computer_settings", action="volume_set", value="30") == "Volume set to 30%."
    assert fake_platform.called("set_volume") == [(30,)]
    assert store.undo() == "Volume back to 50%."
    assert fake_platform.called("set_volume")[-1] == (50,)


def test_volume_up_steps_from_the_current_level(call_tool, fake_platform):
    fake_platform.answers["get_volume"] = 95
    assert call_tool("computer_settings", action="volume_up") == "Volume set to 100%."
    call_tool("computer_settings", action="volume_down")
    assert fake_platform.called("set_volume") == [(100,), (85,)]


def test_description_with_a_number_sets_the_volume(call_tool, fake_platform):
    call_tool("computer_settings", description="set volume to 30")
    assert fake_platform.called("set_volume") == [(30,)]


def test_brightness_and_dark_mode_push_undo(call_tool, fake_platform):
    call_tool("computer_settings", action="brightness_up")
    assert store.undo() == "Brightness stepped back."
    assert fake_platform.called("brightness") == [(10,), (-10,)]
    assert call_tool("computer_settings", action="dark_mode") == "Dark mode is now on."
    assert store.undo() == "Theme switched back."
    assert fake_platform.called("toggle") == [("dark_mode",), ("dark_mode",)]


@pytest.mark.parametrize("phrase", ["lock on this tab", "lock this tab", "keep me in this tab",
                                    "this is the tab", "stay on this tab", "lock this app",
                                    "okay I'm gonna need you to keep me in this tab"])
def test_focus_phrases_never_lock_the_screen(phrase, call_tool, fake_platform):
    assert _detect_action(phrase)["action"] != "lock_screen"
    call_tool("computer_settings", description=phrase)
    assert fake_platform.called("power") == []


def test_real_lock_still_works(call_tool, fake_platform):
    assert _detect_action("lock")["action"] == "lock_screen"
    assert _detect_action("lock the pc")["action"] == "lock_screen"
    call_tool("computer_settings", description="lock the pc")
    assert fake_platform.called("power") == [("lock",)]


def test_detect_action_collisions():
    assert _detect_action("close 2 processes")["action"] != "volume_set"
    assert _detect_action("sesi 30 yap") == {"action": "volume_set", "value": 30}
    for phrase in ("close tab", "close this tab", "shut this tab", "kill tab", "close active tab"):
        assert _detect_action(phrase)["action"] == "close_tab"
    assert _detect_action("unmute my mic")["action"] == "unmute_mic"
    assert _detect_action("fullscren")["action"] in ("fullscreen", "full_screen")
    assert _detect_action("toggle wi-fi")["action"] == "toggle_wifi"
    assert _detect_action("")["action"] == ""


def test_near_miss_gets_a_suggestion(call_tool, fake_platform):
    out = call_tool("computer_settings", action="zoomify")
    assert out == _suggest("zoomify") and "zoom_in" in out
    assert fake_platform.calls == []
    assert call_tool("computer_settings") == "Tell me which computer action you want."


def test_type_text_pastes_and_can_press_enter(call_tool, fake_platform):
    out = call_tool("computer_settings", action="type_text", value="héllo ✓", press_enter="true")
    assert out == "Typed 7 characters."
    assert fake_platform.calls == [("paste_text", ("héllo ✓",)), ("press", ("enter",))]


def test_platform_error_is_a_sentence(call_tool, fake_platform):
    fake_platform.answers["set_volume"] = PlatformError()
    assert call_tool("computer_settings", action="volume_set", value="20") == \
        "That is not supported on this system."
    assert store.undo() == "Nothing to undo."
    fake_platform.name = "mac"
    fake_platform.can_move_windows = False
    assert call_tool("computer_settings", action="snap_left") == \
        "That is not supported on this system."


# ---- computer_control -------------------------------------------------------
def test_typing_uses_paste_text(call_tool, fake_platform):
    assert call_tool("computer_control", action="type", text="naïve") == "Typed 5 characters."
    assert fake_platform.calls == [("paste_text", ("naïve",))]
    call_tool("computer_control", action="smart_type", text="x")
    assert fake_platform.calls[1:] == [("hotkey", ("mod", "a")), ("paste_text", ("x",))]
    assert call_tool("computer_control", action="type") == "No text provided to type."


def test_clicks_keys_and_scroll(call_tool, fake_platform):
    call_tool("computer_control", action="click", x=5, y=6)
    call_tool("computer_control", action="double_click", x=5, y=6)
    call_tool("computer_control", action="right_click", x=5, y=6)
    assert fake_platform.called("click") == [(5, 6, "left", 1), (5, 6, "left", 2),
                                             (5, 6, "right", 1)]
    assert call_tool("computer_control", action="click", x=5) == "I need both x and y to click."
    call_tool("computer_control", action="hotkey", keys="Cmd + Shift+t")
    assert fake_platform.called("hotkey") == [("mod", "shift", "t")]
    call_tool("computer_control", action="press", key="Tab")
    assert fake_platform.called("press") == [("tab",)]
    call_tool("computer_control", action="scroll", direction="up", amount=4)
    call_tool("computer_control", action="scroll", direction="left")
    assert fake_platform.called("scroll") == [(4, False), (-3, True)]


def test_copy_reads_the_clipboard_and_paste_writes(call_tool, fake_platform, monkeypatch):
    monkeypatch.setitem(sys.modules, "pyperclip", types.SimpleNamespace(paste=lambda: "copied"))
    assert call_tool("computer_control", action="copy") == "copied"
    call_tool("computer_control", action="paste", text="abc")
    call_tool("computer_control", action="paste")
    assert fake_platform.calls == [("paste_text", ("abc",)), ("hotkey", ("mod", "v"))]

    def broken():
        raise RuntimeError("no clipboard")
    monkeypatch.setitem(sys.modules, "pyperclip", types.SimpleNamespace(paste=broken))
    assert call_tool("computer_control", action="copy") == "I could not reach the clipboard."


def test_screenshot_goes_to_the_desktop_or_a_guarded_path(call_tool, services, tmp_paths):
    assert call_tool("computer_control", action="screenshot") == \
        "Vision is not available right now."
    services.vision = FakeVision()
    desktop = Path.home() / "Desktop"
    desktop.mkdir(parents=True)
    out = call_tool("computer_control", action="screenshot")
    saved = list(desktop.glob("alfred_screenshot_*.jpg"))
    assert len(saved) == 1 and saved[0].read_bytes() == b"JPEG" and saved[0].name in out
    call_tool("computer_control", action="screenshot", path="desktop/shots/one.png")
    assert (desktop / "shots" / "one.jpg").read_bytes() == b"JPEG"
    assert "already a file" in call_tool("computer_control", action="screenshot",
                                         path="desktop/shots/one.png")
    blocked = call_tool("computer_control", action="screenshot",
                        path=str(tmp_paths / "code" / "x.jpg"))
    assert blocked == "I am not allowed to write there."


def test_wait_is_capped_and_cancellable(call_tool, ctx):
    ctx.cancel.set()
    assert call_tool("computer_control", action="wait", seconds=600) == "Waited 5 seconds."


def test_focus_window(call_tool, fake_platform):
    assert call_tool("computer_control", action="focus_window", title="Safari") == "Focused Safari."
    fake_platform.answers["focus_window"] = False
    assert "could not find" in call_tool("computer_control", action="focus_window", title="Nope")


def test_screen_find_and_click_by_ocr(call_tool, services, fake_platform):
    services.vision = FakeVision([("Cancel", 0.1, 0.1, 0.1, 0.1), ("Save", 0.4, 0.6, 0.2, 0.2)])
    assert call_tool("computer_control", action="screen_find", description="save") == \
        "0.5000,0.7000"
    assert call_tool("computer_control", action="screen_click", description="save") == \
        "Clicked save."
    assert fake_platform.called("click") == [(720, 630)]


def test_screen_find_falls_back_to_the_model(call_tool, services, fake_llm, fake_platform):
    services.vision = FakeVision()
    fake_llm.replies = [[250, 500]]
    assert call_tool("computer_control", action="screen_find", description="gear icon") == \
        "0.5000,0.2500"
    assert call_tool("computer_control", action="screen_find", description="gear icon") == \
        "NOT_FOUND"
    assert "could not find" in call_tool("computer_control", action="screen_click",
                                         description="gear icon")
    assert fake_platform.called("click") == []


@pytest.mark.parametrize("action", ["random_data", "user_data"])
def test_fake_data_is_refused(action, call_tool, fake_platform):
    assert "no longer supported" in call_tool("computer_control", action=action, field="email")
    assert fake_platform.calls == []


def test_control_errors_are_sentences(call_tool, fake_platform):
    fake_platform.answers["paste_text"] = PlatformError("I could not reach the clipboard.")
    assert call_tool("computer_control", action="type", text="x") == \
        "I could not reach the clipboard."
    assert "Unknown" in call_tool("computer_control", action="levitate")


# ---- window_manager ---------------------------------------------------------
def test_snap_geometry_for_1440_by_900():
    assert _frame("left", 1440, 900) == (0, 0, 720, 900)
    assert _frame("right", 1440, 900) == (720, 0, 720, 900)
    assert _frame("top", 1440, 900) == (0, 0, 1440, 450)
    assert _frame("bottom", 1440, 900) == (0, 450, 1440, 450)
    assert _frame("top_left", 1440, 900) == (0, 0, 720, 450)
    assert _frame("top_right", 1440, 900) == (720, 0, 720, 450)
    assert _frame("bottom_left", 1440, 900) == (0, 450, 720, 450)
    assert _frame("bottom_right", 1440, 900) == (720, 450, 720, 450)
    assert _frame("right", 1441, 901) == (720, 0, 721, 901)


def test_window_actions(call_tool, fake_platform):
    other = {"app": "Safari", "title": "Apple", "x": 0, "y": 0, "w": 500, "h": 400, "id": "9:0"}
    fake_platform.answers["windows"] = [other, WINDOW]
    assert call_tool("window_manager", action="snap_left") == "Moved Desktop to the left half."
    call_tool("window_manager", action="bottom_right", window="appl")
    call_tool("window_manager", action="centre", window="safari")
    call_tool("window_manager", action="resize", width=300, height=200)
    assert fake_platform.called("move_window") == [
        ("7:0", 0, 0, 720, 900), ("9:0", 720, 450, 720, 450), ("9:0", 470, 250, 500, 400),
        ("7:0", 10, 20, 300, 200)]
    call_tool("window_manager", action="fullscreen")
    call_tool("window_manager", action="minimise", window="Apple")
    call_tool("window_manager", action="restore")
    assert fake_platform.called("window_state") == [("7:0", "maximize"), ("9:0", "minimize"),
                                                    ("7:0", "restore")]
    assert call_tool("window_manager", action="list") == \
        "Open windows: Finder: Desktop; Safari: Apple."
    call_tool("window_manager", action="tile", window="Desktop", second_window="Apple")
    assert fake_platform.called("move_window")[-2:] == [("7:0", 0, 0, 720, 900),
                                                        ("9:0", 720, 0, 720, 900)]


def test_window_failures_are_sentences(call_tool, fake_platform):
    assert call_tool("window_manager", action="left") == \
        "I could not tell which window is focused."
    assert call_tool("window_manager", action="left", window="zzz") == \
        "I could not find a window matching zzz."
    assert "Unknown window action" in call_tool("window_manager", action="explode")
    fake_platform.answers["windows"] = [WINDOW]
    fake_platform.answers["move_window"] = PlatformError("That window is no longer open.")
    assert call_tool("window_manager", action="left") == "That window is no longer open."
    fake_platform.can_move_windows = False
    assert call_tool("window_manager", action="left") == computer._NO_WINDOWS
    assert fake_platform.called("move_window") == [("7:0", 0, 0, 720, 900)]


# ---- open_app ---------------------------------------------------------------
def test_open_app_with_a_url_or_domain(call_tool, fake_platform):
    assert call_tool("open_app", app_name="https://example.com/a?b=1") == \
        "Opened example.com in the browser."
    call_tool("open_app", app_name="github.com")
    assert fake_platform.called("open_url") == [("https://example.com/a?b=1",),
                                                ("https://github.com",)]
    assert fake_platform.called("open_app") == []
    assert call_tool("open_app", app_name="file:///etc/passwd") == \
        "I can only open apps and web addresses."


def test_open_app_by_name(call_tool, fake_platform):
    assert call_tool("open_app", app_name="Spotify") == "Opened Spotify."
    fake_platform.answers["open_app"] = "Visual Studio Code"
    assert call_tool("open_app", app_name="vscode") == "Opened Visual Studio Code."
    assert fake_platform.called("open_app") == [("Spotify",), ("vscode",)]
    assert call_tool("open_app", app_name="") == "Missing: app_name."


def test_open_app_failure_is_honest(call_tool, fake_platform):
    fake_platform.answers["open_app"] = PlatformError("I could not find an app called Blorp.")
    assert call_tool("open_app", app_name="Blorp") == \
        "I could not confirm that Blorp opened. I could not find an app called Blorp."
    assert "opened youtube.com" in call_tool("open_app", app_name="YouTube")
    assert fake_platform.called("open_url") == [("https://youtube.com",)]


def test_import_is_light():
    assert "pyautogui" not in sys.modules and "pyperclip" not in sys.modules
