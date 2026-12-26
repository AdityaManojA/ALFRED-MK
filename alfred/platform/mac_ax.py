"""Read and drive any Mac app's window through the Accessibility API (AXUIElement), the way
mac_page.py drives a browser page.

snapshot() numbers the window's elements; press/set_text act on a number from the last
snapshot. list_windows/move_window/set_window_state serve MacPlatform. Needs the Accessibility
permission for the process: System Settings > Privacy & Security > Accessibility.
"""
from __future__ import annotations

import threading
from typing import Any

from alfred import AlfredError, proc

MAX_ELEMENTS = 200      # keeps the prompt small
MAX_DEPTH = 25          # Finder and Mail nest deep
MAX_VISITED = 2000      # stop walking huge lists after this many nodes

PERMISSION_HINT = ("macOS has not given Alfred Accessibility access, so I cannot read or "
                   "press anything in other apps. Allow it in System Settings > Privacy & "
                   "Security > Accessibility (turn on Alfred, or the terminal running it), "
                   "then ask again.")

# roles worth a number even without a label
_ACTIONABLE = {"AXButton", "AXCheckBox", "AXRadioButton", "AXPopUpButton", "AXMenuButton",
               "AXTextField", "AXTextArea", "AXComboBox", "AXSearchField", "AXSlider", "AXTab"}
_SKIP = {"AXImage", "AXRow", "AXCell", "AXColumn", "AXSplitter", "AXScrollBar"}  # text shows anyway
_MENUS = ("AXMenuBar", "AXMenu")
_MODS = {"cmd": "command", "command": "command", "opt": "option", "option": "option",
         "alt": "option", "ctrl": "ctrl", "control": "ctrl", "shift": "shift"}
# macOS virtual key codes (US layout): the position in this string is the code
_CODES: dict[str, int] = {c: i for i, c in enumerate(
    "asdfhgzxcv\0bqweryt123465=97-80]ou[ip\0lj'k;\\,/nm.") if c != "\0"}
_CODES.update({"return": 36, "enter": 36, "tab": 48, "space": 49, "`": 50, "backspace": 51,
               "delete": 51, "escape": 53, "esc": 53, "del": 117, "home": 115, "end": 119,
               "pageup": 116, "pagedown": 121, "left": 123, "right": 124, "down": 125,
               "up": 126, "f1": 122, "f2": 120, "f3": 99, "f4": 118, "f5": 96, "f6": 97,
               "f7": 98, "f8": 100, "f9": 101, "f10": 109, "f11": 103, "f12": 111})


class AXError(AlfredError):
    """Speakable. needs_user marks a permission only the user can grant."""
    def __init__(self, text: str, *, needs_user: bool = False) -> None:
        super().__init__(text)
        self.needs_user = needs_user


_ax: dict = {}          # AX C functions, loaded on first use (no extra pyobjc package needed)
_refs: list = []        # elements of the last snapshot; element N is _refs[N - 1]
_wins: dict[str, Any] = {}    # window id of the last list_windows -> its element


def _pause(seconds: float) -> None:
    # shortcut: a plain bounded wait, the AX API has no "app is ready" signal without a run
    # loop; replace with an NSWorkspace launch notification if this ever runs on the UI thread
    threading.Event().wait(seconds)


def _f(name: str) -> Any:
    if not _ax:
        import objc
        from Foundation import NSBundle
        b = NSBundle.bundleWithPath_("/System/Library/Frameworks/ApplicationServices.framework")
        objc.loadBundleFunctions(b, _ax, [("AXIsProcessTrusted", b"Z"),
                                          ("AXUIElementGetTypeID", b"Q"),
                                          ("AXValueGetTypeID", b"Q")])
        el = b"^{__AXUIElement=}"
        objc.registerCFSignature("AXUIElementRef", el, _ax["AXUIElementGetTypeID"]())
        objc.registerCFSignature("AXValueRef", b"^{__AXValue=}", _ax["AXValueGetTypeID"]())
        kept = {"retval": {"already_cfretained": True}}
        objc.loadBundleFunctions(b, _ax, [
            ("AXUIElementCreateApplication", el + b"i", "", kept),
            ("AXUIElementCopyAttributeValue", b"i" + el + b"@o^@", "",
             {"arguments": {2: {"already_cfretained": True}}}),
            ("AXUIElementSetAttributeValue", b"i" + el + b"@@"),
            ("AXUIElementPerformAction", b"i" + el + b"@"),
            # CGPoint and CGSize are both two doubles, so one signature reads or makes either
            ("AXValueGetValue", b"Z^{__AXValue=}Io^{CGPoint=dd}"),
            ("AXValueCreate", b"^{__AXValue=}In^{CGPoint=dd}", "", kept),
        ])
    return _ax[name]


def trusted() -> bool:
    return bool(_f("AXIsProcessTrusted")())


def _need_trust() -> None:
    if not trusted():
        raise AXError(PERMISSION_HINT, needs_user=True)


def _attr(el: Any, name: str) -> Any:
    err, val = _f("AXUIElementCopyAttributeValue")(el, name, None)
    return val if err == 0 else None


def _set(el: Any, name: str, value: Any) -> bool:
    return _f("AXUIElementSetAttributeValue")(el, name, value) == 0


def _do(el: Any, action: str) -> bool:
    return _f("AXUIElementPerformAction")(el, action) == 0


def _running(name: str) -> Any:
    """The running app called `name` (case-insensitive), or None."""
    # NSWorkspace.runningApplications goes stale without a run loop; this query does not
    from AppKit import NSBundle, NSRunningApplication, NSWorkspace
    path = NSWorkspace.sharedWorkspace().fullPathForApplication_(name)
    bid = path and NSBundle.bundleWithPath_(path).bundleIdentifier()
    if bid:
        return next(iter(NSRunningApplication.runningApplicationsWithBundleIdentifier_(bid)), None)
    want = name.lower().removesuffix(".app")
    return next((a for a in NSWorkspace.sharedWorkspace().runningApplications()
                 if (a.localizedName() or "").lower() == want), None)


def is_running(name: str) -> bool:
    return _running(name) is not None


def open_app(name: str) -> str:
    """Start or bring forward `name`; returns its real name. Raises AXError if it never runs."""
    name = name.strip()
    # a dash would be read by `open` as an option, a slash as a path to any bundle on disk
    if not name or name.startswith("-") or "/" in name:
        raise AXError(f"I could not find an app called {name}.")
    app = _running(name)
    if app is None:
        if not proc.run(["open", "-a", name], timeout=10).ok:
            raise AXError(f"I could not find an app called {name}.")
        for _ in range(33):                 # about 10 s
            app = _running(name)
            if app is not None:
                break
            _pause(0.3)
        else:
            raise AXError(f"{name} did not start.")
    app.activateWithOptions_(1 << 1)        # NSApplicationActivateIgnoringOtherApps
    _pause(0.4)                             # the window needs a moment to come forward
    return str(app.localizedName())


def _app_el(name: str) -> Any:
    app = _running(name)
    if app is None:
        raise AXError(f"{name} is not running.")
    return _f("AXUIElementCreateApplication")(app.processIdentifier())


def _label(el: Any) -> str:
    parts = [_attr(el, "AXTitle"), _attr(el, "AXDescription")]
    val = _attr(el, "AXValue")
    if isinstance(val, str) and val != parts[0]:
        parts.append(val[:200])
    if not any(parts):
        parts.append(_attr(el, "AXHelp") or _attr(el, "AXPlaceholderValue")
                     or _attr(el, "AXIdentifier"))
    text = " | ".join(str(p).strip() for p in parts
                      if p and str(p).strip() and not str(p).startswith("_NS:"))
    return " ".join(text.split())[:80]


def snapshot(app: str) -> dict:
    """The front window of `app` as numbered lines: [N] Role "label" (disabled)."""
    _need_trust()
    root = _app_el(app)
    win = _attr(root, "AXFocusedWindow") or _attr(root, "AXMainWindow") or next(
        iter(_attr(root, "AXWindows") or []), None)
    _refs.clear()
    if win is None:
        return {"app": app, "window": "(no window open)", "elements": []}
    lines: list[str] = []
    visited = 0
    stack = [(win, 0)]
    while stack and len(_refs) < MAX_ELEMENTS and visited < MAX_VISITED:
        el, depth = stack.pop()
        visited += 1
        role = _attr(el, "AXRole") or ""
        if role in _MENUS:
            continue
        if el is not win and role not in _SKIP:
            # a secure field's value is never read into the prompt
            label = "" if _attr(el, "AXSubrole") == "AXSecureTextField" else _label(el)
            if label or role in _ACTIONABLE:
                _refs.append(el)
                off = "" if _attr(el, "AXEnabled") is not False else " (disabled)"
                lines.append(f'[{len(_refs)}] {role.removeprefix("AX")} "{label}"{off}')
        if depth < MAX_DEPTH:
            stack.extend((c, depth + 1) for c in reversed(list(_attr(el, "AXChildren") or [])))
    return {"app": app, "window": _attr(win, "AXTitle") or "(untitled)", "elements": lines}


def _ref(n: object) -> Any:
    if not str(n).strip().isdigit() or not 1 <= int(str(n)) <= len(_refs):
        raise AXError(f"There is no element {n} in the last snapshot.")
    return _refs[int(str(n)) - 1]


def _pair(el: Any, name: str, kind: int) -> tuple[float, float] | None:
    """An AXPosition (kind 1) or AXSize (kind 2) attribute as two numbers."""
    val = _attr(el, name)
    if val is None:
        return None
    ok, p = _f("AXValueGetValue")(val, kind, None)
    return (float(p[0]), float(p[1])) if ok else None


def press(n: object) -> str:
    el = _ref(n)
    if _do(el, "AXPress"):
        return "pressed"
    pos, size = _pair(el, "AXPosition", 1), _pair(el, "AXSize", 2)
    if pos is None or size is None:
        raise AXError("That element has no position on screen.")
    import pyautogui
    x, y = pos[0] + size[0] / 2, pos[1] + size[1] / 2
    pyautogui.click(x, y)
    return f"clicked at {int(x)},{int(y)}"


def set_text(n: object, text: str, submit: bool = False) -> str:
    """Put text in a field. Secure (password) fields are refused: only the user types those."""
    el = _ref(n)
    if _attr(el, "AXSubrole") == "AXSecureTextField":
        raise AXError("That is a password field. Please type the password yourself.",
                      needs_user=True)
    _set(el, "AXFocused", True)
    if not _set(el, "AXValue", text):
        # field refuses a direct value: type it (argv, never interpolated into the script)
        res = proc.osascript('on run argv\ntell application "System Events" to keystroke '
                             "(item 1 of argv)\nend run", text, timeout=20)
        if not res.ok:
            raise AXError(res.err.strip() or "Typing failed.")
    if submit:
        key("return")
    return "typed"


def key(combo: str) -> str:
    """Press a key or shortcut in the front app, e.g. 'cmd+n', 'Return', 'shift+tab'."""
    # pyautogui.hotkey loses Command on recent macOS (cmd+w typed a bare "w"): post the key
    # with its modifier flags set instead
    parts = [p.strip().lower() for p in combo.split("+") if p.strip()]
    if not parts or parts[-1] not in _CODES:
        raise AXError(f"Unknown key {combo!r}.")
    import Quartz
    flags = {"command": Quartz.kCGEventFlagMaskCommand, "ctrl": Quartz.kCGEventFlagMaskControl,
             "option": Quartz.kCGEventFlagMaskAlternate, "shift": Quartz.kCGEventFlagMaskShift}
    mask = 0
    for mod in parts[:-1]:
        if mod not in _MODS:
            raise AXError(f"Unknown modifier {mod!r}.")
        mask |= flags[_MODS[mod]]
    code = _CODES[parts[-1]]
    for down in (True, False):
        ev = Quartz.CGEventCreateKeyboardEvent(None, code, down)
        Quartz.CGEventSetFlags(ev, mask)
        Quartz.CGEventPost(Quartz.kCGHIDEventTap, ev)
        _pause(0.03)
    return f"pressed {combo}"


def _title(s: str) -> str:
    return s.replace("…", "").replace("...", "").strip().lower()


def menu(app: str, path: str) -> str:
    """Pick a menu-bar item of `app` by path, e.g. 'File > New Note'."""
    _need_trust()
    names = [p.strip() for p in path.split(">") if p.strip()]
    level = _attr(_app_el(app), "AXMenuBar")
    for i, name in enumerate(names):
        items = list(_attr(level, "AXChildren") or []) if level is not None else []
        hit = next((it for it in items
                    if _title(_attr(it, "AXTitle") or "") == _title(name)), None)
        if hit is None:
            have = ", ".join(t for t in ((_attr(it, "AXTitle") or "") for it in items) if t)
            raise AXError(f"There is no menu item {name!r}; there is: {have[:300]}")
        if i == len(names) - 1:
            if not _do(hit, "AXPress"):
                raise AXError(f"{name!r} could not be chosen. It may be disabled.")
            return f"chose {path}"
        level = next(iter(_attr(hit, "AXChildren") or []), None)    # its AXMenu
    raise AXError("The menu path is empty.")


# ---- windows of every app (MacPlatform.windows / move_window / window_state) ----
def list_windows() -> list[dict]:
    """Every window of every regular app: {"app","title","x","y","w","h","id"}. Empty
    without the Accessibility permission. The ids are good until the next call."""
    if not trusted():
        return []
    from AppKit import NSWorkspace
    _wins.clear()
    out: list[dict] = []
    for app in NSWorkspace.sharedWorkspace().runningApplications():
        if app.activationPolicy() != 0:     # regular apps only: no agents, no helpers
            continue
        pid = int(app.processIdentifier())
        root = _f("AXUIElementCreateApplication")(pid)
        for i, win in enumerate(_attr(root, "AXWindows") or []):
            pos, size = _pair(win, "AXPosition", 1), _pair(win, "AXSize", 2)
            if pos is None or size is None:
                continue
            _wins[f"{pid}:{i}"] = win
            out.append({"app": str(app.localizedName() or ""),
                        "title": str(_attr(win, "AXTitle") or ""), "x": int(pos[0]),
                        "y": int(pos[1]), "w": int(size[0]), "h": int(size[1]),
                        "id": f"{pid}:{i}"})
    return out


def _win(window_id: object) -> Any:
    _need_trust()
    if str(window_id) not in _wins:
        list_windows()
    if str(window_id) not in _wins:
        raise AXError("That window is no longer open.")
    return _wins[str(window_id)]


def move_window(window_id: object, x: int, y: int, w: int, h: int) -> None:
    win, make = _win(window_id), _f("AXValueCreate")
    moved = _set(win, "AXPosition", make(1, (float(x), float(y))))
    sized = _set(win, "AXSize", make(2, (float(w), float(h))))
    if not (moved or sized):
        raise AXError("That window cannot be moved.")


def set_window_state(window_id: object, state: str) -> None:
    """minimize | maximize | restore | close | fullscreen."""
    win = _win(window_id)
    if state == "maximize":
        from AppKit import NSScreen
        full, vis = NSScreen.mainScreen().frame(), NSScreen.mainScreen().visibleFrame()
        # AppKit counts y from the bottom of the screen, Accessibility from the top
        top = full.size.height - (vis.origin.y + vis.size.height)
        return move_window(window_id, int(vis.origin.x), int(top), int(vis.size.width),
                           int(vis.size.height))
    if state == "minimize":
        ok = _set(win, "AXMinimized", True)
    elif state == "restore":
        ok = any([_set(win, "AXFullScreen", False), _set(win, "AXMinimized", False)])
    elif state == "fullscreen":
        ok = _set(win, "AXFullScreen", True)
    elif state == "close":
        button = _attr(win, "AXCloseButton")
        ok = button is not None and _do(button, "AXPress")
    else:
        raise AXError(f"Unknown window state {state!r}.")
    if not ok:
        raise AXError(f"That window would not {state}.")
