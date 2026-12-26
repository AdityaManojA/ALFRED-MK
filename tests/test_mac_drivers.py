"""mac_page and mac_ax: the osascript argv they build and how failures surface. No real
process, browser or Accessibility call: fake_proc and patched module internals only."""
from __future__ import annotations

import sys
from types import SimpleNamespace

import pytest

from alfred.platform import mac_ax, mac_page

HOSTILE = 'x"; do shell script "rm -rf ~"; "'


def script(fake_proc, i: int = -1) -> str:
    return fake_proc.kw[i]["input"]


# ---------------------------------------------------------------- mac_page
def test_run_js_passes_javascript_as_argv(fake_proc):
    fake_proc.on("osascript", out="hello\n")
    assert mac_page.run_js("Safari", "document.title") == "hello"
    assert fake_proc.calls == [["osascript", "-", "document.title", "document.readyState"]]
    assert 'tell application "Safari"' in script(fake_proc)
    assert "do JavaScript (item 1 of argv) in current tab of front window" in script(fake_proc)
    assert "document.title" not in script(fake_proc)


def test_chromium_uses_execute_and_unknown_app_is_refused(fake_proc):
    fake_proc.on("osascript", out="1")
    mac_page.run_js("Google Chrome", "1")
    assert "execute active tab of front window javascript (item 1 of argv)" in script(fake_proc)
    with pytest.raises(mac_page.PageError):
        mac_page.run_js('Finder" to delete every file "', "1")
    assert len(fake_proc.calls) == 1        # nothing ran for the refused name


def test_click_keeps_hostile_text_out_of_the_script(fake_proc):
    fake_proc.on("osascript", out="Sign in")
    assert mac_page.click("Safari", HOSTILE) == "Clicked 'Sign in'"
    assert "rm -rf" not in script(fake_proc)
    assert "rm -rf" in fake_proc.calls[0][2]
    assert 'is "complete"' in script(fake_proc)     # waits for the page inside the one call


def test_click_nothing_matches(fake_proc):
    fake_proc.on("osascript", out="none")
    with pytest.raises(mac_page.PageError, match="Nothing on the page matches"):
        mac_page.click("Safari", 99)


def test_goto_argv_and_scheme_guard(fake_proc):
    fake_proc.on("osascript")
    assert mac_page.goto("Brave Browser", "example.com/a?b=1&c=2") == \
        "Opened https://example.com/a?b=1&c=2"
    assert fake_proc.calls[0] == ["osascript", "-", "https://example.com/a?b=1&c=2",
                                  "location.href", "document.readyState"]
    assert "set URL of active tab of front window to (item 1 of argv)" in script(fake_proc)
    assert "example.com" not in script(fake_proc)
    assert "set before" not in script(fake_proc)    # 'before' is reserved in AppleScript
    with pytest.raises(mac_page.PageError, match="web addresses"):
        mac_page.goto("Safari", "file:///etc/passwd")
    assert len(fake_proc.calls) == 1


@pytest.mark.parametrize("err, needs_user, part", [
    ("execution error: boom (-2700)", False, "boom"),
    ("Allow JavaScript from Apple Events is turned off", True, "Develop menu"),
    ("Not authorized to send Apple events to Safari. (-1743)", True, "Automation"),
    ("osascript is not allowed to send keystrokes. (1002)", True, "Accessibility"),
])
def test_stderr_becomes_page_error(fake_proc, err, needs_user, part):
    fake_proc.on("osascript", err=err, code=1)
    with pytest.raises(mac_page.PageError) as e:
        mac_page.run_js("Safari", "1")
    assert part in str(e.value) and e.value.needs_user is needs_user


def test_timeout_is_a_sentence(fake_proc):
    fake_proc.on("osascript", err="timeout", code=124)
    with pytest.raises(mac_page.PageError, match="did not answer"):
        mac_page.wait_ready("Safari")


def test_snapshot_parses_and_rejects_garbage(fake_proc):
    fake_proc.on("osascript", out='{"url":"https://a.b/","title":"T","text":"hi","controls":[]}')
    assert mac_page.snapshot("Safari")["title"] == "T"
    fake_proc.on("osascript", out="missing value")
    with pytest.raises(mac_page.PageError, match="could not read the page"):
        mac_page.snapshot("Safari")


def test_type_text_encodes_text_and_refuses_passwords(fake_proc):
    fake_proc.on("osascript", out="ok")
    assert mac_page.type_text("Safari", 3, 'say "hi"', submit=True) == \
        "Typed 'say \"hi\"' and submitted"
    assert r'const v="say \"hi\""' in fake_proc.calls[0][2]
    assert 'say "hi"' not in script(fake_proc)
    fake_proc.on("osascript", out="password")
    with pytest.raises(mac_page.PageError) as e:
        mac_page.type_text("Safari", 1, "hunter2")
    assert e.value.needs_user


def test_press_key_code_and_typed_key(fake_proc):
    fake_proc.on("osascript")
    mac_page.press("Safari", "Enter")
    assert fake_proc.calls[-1] == ["osascript", "-"]
    assert 'tell application "System Events" to key code 36' in script(fake_proc)
    mac_page.press("Safari", '"')
    assert fake_proc.calls[-1] == ["osascript", "-", '"']
    assert "keystroke (item 1 of argv)" in script(fake_proc)


def test_scroll_history_new_tab(fake_proc):
    fake_proc.on("osascript", out="ok")
    assert mac_page.scroll("Safari", "up") == "Scrolled up"
    assert "window.scrollBy(0,-innerHeight" in fake_proc.calls[-1][2]
    assert mac_page.history("Safari", "back") == "Went back"
    assert fake_proc.calls[-1][2] == "history.back();'ok'"
    assert mac_page.new_tab("Google Chrome") == "Opened a new tab in Google Chrome"
    assert "make new tab at end of tabs of front window" in script(fake_proc)


def test_tab_candidates():
    assert mac_page.tab_candidates("https://www.YouTube.com/") == [
        "https://www.youtube.com/", "youtube.com", "youtube"]
    assert mac_page.tab_candidates("my inbox") == ["my inbox"]


def test_close_tab_matching_uses_argv(fake_proc):
    fake_proc.on("osascript", out="closed YouTube - Home")
    assert mac_page.close_tab("Google Chrome", 'you"tube.com') == "Closed the tab 'YouTube - Home'"
    assert fake_proc.calls[0][:3] == ["osascript", "-", 'you"tube.com']
    assert 'you"tube' not in script(fake_proc)
    assert "title of t contains c" in script(fake_proc)
    fake_proc.on("osascript", out="none")
    with pytest.raises(mac_page.PageError, match="No open tab in Safari matches inbox"):
        mac_page.close_tab("Safari", "inbox")
    assert "name of t contains c" in script(fake_proc)


def test_close_active_tab_switch_reopen_close_window(fake_proc):
    fake_proc.on("osascript")
    mac_page.close_tab("Safari")
    assert "close current tab of front window" in script(fake_proc)
    assert mac_page.switch_tab("Safari", "prev") == "Switched to the previous tab"
    assert 'keystroke "[" using {command down, shift down}' in script(fake_proc)
    mac_page.switch_tab("Safari")
    assert 'keystroke "]"' in script(fake_proc)
    mac_page.reopen_tab("Safari")
    assert 'keystroke "t" using {command down, shift down}' in script(fake_proc)
    mac_page.close_window("Microsoft Edge")
    assert "close front window" in script(fake_proc)


PLIST = """<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>LSHandlers</key><array>
<dict><key>LSHandlerURLScheme</key><string>mailto</string>
<key>LSHandlerRoleAll</key><string>com.apple.mail</string></dict>
<dict><key>LSHandlerURLScheme</key><string>https</string>
<key>LSHandlerRoleAll</key><string>com.brave.browser</string></dict>
</array></dict></plist>"""


def test_pick_browser(fake_proc):
    assert mac_page.pick_browser(" Chrome ") == "Google Chrome"
    with pytest.raises(mac_page.PageError, match="not firefox"):
        mac_page.pick_browser("firefox")
    assert fake_proc.calls == []
    fake_proc.on("defaults", out=PLIST)
    assert mac_page.pick_browser() == "Brave Browser"
    fake_proc.on("defaults", out="", code=1, err="Domain does not exist")
    assert mac_page.pick_browser("") == "Safari"


# ---------------------------------------------------------------- mac_ax
@pytest.fixture
def ax(monkeypatch):
    """mac_ax with the Accessibility C calls replaced: elements are plain dicts."""
    sets: list[tuple] = []
    monkeypatch.setattr(mac_ax, "trusted", lambda: True)
    monkeypatch.setattr(mac_ax, "_pause", lambda s: None)
    monkeypatch.setattr(mac_ax, "_attr", lambda el, name: el.get(name))
    monkeypatch.setattr(mac_ax, "_pair", lambda el, name, kind: el.get(name))
    monkeypatch.setattr(mac_ax, "_set", lambda el, name, v: (
        sets.append((name, v)), name not in el.get("refuse", ()))[1])
    monkeypatch.setattr(mac_ax, "_do", lambda el, action: (
        sets.append((action,)), action not in el.get("refuse", ()))[1])
    monkeypatch.setattr(mac_ax, "_refs", [])
    monkeypatch.setattr(mac_ax, "_wins", {})
    mac_ax.sets = sets
    yield mac_ax
    del mac_ax.sets


def test_key_code_table():
    c = mac_ax._CODES
    assert (c["a"], c["s"], c["v"], c["b"], c["n"], c["m"], c["l"], c["."], c["0"]) == \
        (0, 1, 9, 11, 45, 46, 37, 47, 29)
    assert (c["return"], c["tab"], c["space"], c["escape"], c["up"]) == (36, 48, 49, 53, 126)
    assert "\0" not in c


def test_snapshot_numbers_elements(ax, monkeypatch):
    win = {"AXRole": "AXWindow", "AXTitle": "Notes", "AXChildren": [
        {"AXRole": "AXButton", "AXTitle": "New Note"},
        {"AXRole": "AXImage", "AXDescription": "decoration"},
        {"AXRole": "AXGroup", "AXChildren": [
            {"AXRole": "AXTextField", "AXValue": "s3cret", "AXSubrole": "AXSecureTextField"},
            {"AXRole": "AXButton", "AXTitle": "Delete", "AXEnabled": False}]},
        {"AXRole": "AXMenu", "AXChildren": [{"AXRole": "AXButton", "AXTitle": "hidden"}]}]}
    monkeypatch.setattr(ax, "_app_el", lambda name: {"AXFocusedWindow": win})
    snap = ax.snapshot("Notes")
    assert snap == {"app": "Notes", "window": "Notes", "elements": [
        '[1] Button "New Note"', '[2] TextField ""', '[3] Button "Delete" (disabled)']}
    assert ax._refs[0]["AXTitle"] == "New Note"
    assert ax.press(1) == "pressed"
    with pytest.raises(ax.AXError, match="no element 9"):
        ax.press(9)
    with pytest.raises(ax.AXError, match="no element 0"):
        ax.press(0)


def test_snapshot_without_permission(ax, monkeypatch):
    monkeypatch.setattr(ax, "trusted", lambda: False)
    with pytest.raises(ax.AXError) as e:
        ax.snapshot("Notes")
    assert str(e.value) == ax.PERMISSION_HINT and e.value.needs_user
    assert ax.list_windows() == []


def test_set_text_direct_then_keystroke_fallback(ax, fake_proc):
    ax._refs[:] = [{}, {"refuse": ("AXValue",)}, {"AXSubrole": "AXSecureTextField"}]
    assert ax.set_text(1, "hello") == "typed"
    assert ("AXValue", "hello") in ax.sets and fake_proc.calls == []
    fake_proc.on("osascript")
    ax.set_text(2, HOSTILE)
    assert fake_proc.calls == [["osascript", "-", HOSTILE]]
    assert "rm -rf" not in script(fake_proc)
    assert "keystroke (item 1 of argv)" in script(fake_proc)
    fake_proc.on("osascript", err="not allowed to send keystrokes", code=1)
    with pytest.raises(ax.AXError, match="not allowed to send keystrokes"):
        ax.set_text(2, "x")
    with pytest.raises(ax.AXError, match="password field") as e:
        ax.set_text(3, "hunter2")
    assert e.value.needs_user


def test_open_app(ax, fake_proc, monkeypatch):
    monkeypatch.setattr(ax, "_running", lambda name: None)
    fake_proc.on("open", code=1, err="Unable to find application named 'Nope'")
    with pytest.raises(ax.AXError, match="could not find an app called Nope"):
        ax.open_app("Nope")
    assert fake_proc.calls == [["open", "-a", "Nope"]]
    fake_proc.on("open")
    with pytest.raises(ax.AXError, match="Slow did not start"):
        ax.open_app("Slow")
    activated: list[int] = []
    app = SimpleNamespace(activateWithOptions_=activated.append, localizedName=lambda: "Notes")
    monkeypatch.setattr(ax, "_running", lambda name: app)
    assert ax.open_app("notes") == "Notes" and activated == [2]
    assert len(fake_proc.calls) == 2        # a running app is not launched again


def test_key_posts_code_and_modifiers(ax, monkeypatch):
    with pytest.raises(ax.AXError, match="Unknown key"):
        ax.key("cmd+nosuchkey")
    posted: list[tuple] = []
    quartz = SimpleNamespace(
        kCGEventFlagMaskCommand=1, kCGEventFlagMaskControl=2, kCGEventFlagMaskAlternate=4,
        kCGEventFlagMaskShift=8, kCGHIDEventTap=0,
        CGEventCreateKeyboardEvent=lambda src, code, down: {"code": code, "down": down},
        CGEventSetFlags=lambda ev, mask: ev.update(mask=mask),
        CGEventPost=lambda tap, ev: posted.append((ev["code"], ev["down"], ev["mask"])))
    monkeypatch.setitem(sys.modules, "Quartz", quartz)
    assert ax.key("Cmd+Shift+N") == "pressed Cmd+Shift+N"
    assert posted == [(45, True, 9), (45, False, 9)]
    with pytest.raises(ax.AXError, match="Unknown modifier"):
        ax.key("hyper+n")


def test_menu(ax, monkeypatch):
    item = {"AXTitle": "New Note"}
    bar = {"AXChildren": [{"AXTitle": "File", "AXChildren": [
        {"AXChildren": [item, {"AXTitle": "Close", "refuse": ("AXPress",)}]}]}]}
    monkeypatch.setattr(ax, "_app_el", lambda name: {"AXMenuBar": bar})
    assert ax.menu("Notes", "File > New Note...") == "chose File > New Note..."
    with pytest.raises(ax.AXError, match="no menu item 'Edit'; there is: File"):
        ax.menu("Notes", "Edit > Copy")
    with pytest.raises(ax.AXError, match="could not be chosen"):
        ax.menu("Notes", "File > Close")


def test_windows_move_and_state(ax, monkeypatch):
    win = {"AXCloseButton": {}, "refuse": ("AXFullScreen",)}
    ax._wins["7:0"] = win
    monkeypatch.setattr(ax, "_f", lambda name: lambda kind, pair: (kind, pair))
    ax.move_window("7:0", 10, 20, 300, 200)
    assert ax.sets == [("AXPosition", (1, (10.0, 20.0))), ("AXSize", (2, (300.0, 200.0)))]
    ax.set_window_state("7:0", "minimize")
    assert ax.sets[-1] == ("AXMinimized", True)
    ax.set_window_state("7:0", "restore")
    ax.set_window_state("7:0", "close")
    assert ax.sets[-1] == ("AXPress",)
    with pytest.raises(ax.AXError, match="would not fullscreen"):
        ax.set_window_state("7:0", "fullscreen")
    with pytest.raises(ax.AXError, match="Unknown window state"):
        ax.set_window_state("7:0", "explode")
    monkeypatch.setattr(ax, "list_windows", lambda: [])
    with pytest.raises(ax.AXError, match="no longer open"):
        ax.move_window("gone", 0, 0, 1, 1)


# ---------------------------------------------------------------- review additions
def test_press_refuses_to_type_a_whole_string(fake_proc):
    with pytest.raises(mac_page.PageError, match="do not know the key"):
        mac_page.press("Safari", "rm -rf ~")
    with pytest.raises(mac_page.PageError):
        mac_page.press("Safari", "")
    assert fake_proc.calls == []


def test_click_never_reports_a_password_value(fake_proc):
    fake_proc.on("osascript", out="INPUT")
    mac_page.click("Safari", 4)
    js = fake_proc.calls[0][2]
    assert "e.type==='password'?'':e.value" in js
    assert "||e.value||" not in js.split("return (")[-1]


def test_a_stale_snapshot_number_does_not_match_by_text(fake_proc):
    fake_proc.on("osascript", out="none")
    with pytest.raises(mac_page.PageError):
        mac_page.click("Safari", 12)
    assert r"(/^\d+$/.test(r)?null:c.find(x=>t(x).includes(l)))" in fake_proc.calls[0][2]


@pytest.mark.parametrize("name", ["/tmp/evil.app", "-n", "  ", "../Evil"])
def test_open_app_refuses_paths_and_options(ax, fake_proc, monkeypatch, name):
    monkeypatch.setattr(ax, "_running", lambda n: pytest.fail("looked up a refused name"))
    with pytest.raises(ax.AXError, match="could not find an app"):
        ax.open_app(name)
    assert fake_proc.calls == []
