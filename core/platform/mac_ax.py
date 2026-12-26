"""
core/platform/mac_ax.py — read and drive any Mac app's window through the Accessibility API
(AXUIElement), the way core/browser/platform/mac_page.py drives a browser page.

snapshot() numbers the window's elements; press/set_text act on a number from the last
snapshot. Needs Accessibility permission for the process (ALFRED.app, or the terminal it runs
from): System Settings > Privacy & Security > Accessibility.
"""
from __future__ import annotations

import subprocess
import time

MAX_ELEMENTS = 200      # keeps the prompt small
MAX_DEPTH = 25          # Finder and Mail nest deep
MAX_VISITED = 2000      # stop walking huge lists after this many nodes

PERMISSION_HINT = ("macOS has not given ALFRED Accessibility access, so I can't read or "
                   "press anything in other apps. Allow it in System Settings > Privacy & "
                   "Security > Accessibility (turn on ALFRED, or the terminal running it), "
                   "then ask again.")

# roles worth a number even without a label
_ACTIONABLE = {"AXButton", "AXCheckBox", "AXRadioButton", "AXPopUpButton", "AXMenuButton",
               "AXTextField", "AXTextArea", "AXComboBox", "AXSearchField", "AXSlider", "AXTab"}
_SKIP = {"AXImage", "AXRow", "AXCell", "AXColumn", "AXSplitter", "AXScrollBar"}   # noise: their text shows anyway
_KEYS = {"cmd": "command", "command": "command", "opt": "option", "option": "option",
         "alt": "option", "ctrl": "ctrl", "control": "ctrl", "shift": "shift",
         "enter": "return", "return": "return", "esc": "escape", "escape": "escape",
         "backspace": "backspace", "delete": "backspace", "del": "delete", "tab": "tab",
         "space": "space", "up": "up", "down": "down", "left": "left", "right": "right",
         "pageup": "pageup", "pagedown": "pagedown", "home": "home", "end": "end"}


class AXError(RuntimeError):
    pass


_ax: dict = {}          # AX C functions, loaded on first use (no extra pyobjc package needed)
_refs: list = []        # elements of the last snapshot; element N is _refs[N - 1]


def _f(name: str):
    if not _ax:
        import objc
        from Foundation import NSBundle
        b = NSBundle.bundleWithPath_("/System/Library/Frameworks/ApplicationServices.framework")
        objc.loadBundleFunctions(b, _ax, [("AXIsProcessTrusted", b"Z"),
                                          ("AXUIElementGetTypeID", b"Q"),
                                          ("AXValueGetTypeID", b"Q")])
        objc.registerCFSignature("AXUIElementRef", b"^{__AXUIElement=}", _ax["AXUIElementGetTypeID"]())
        objc.registerCFSignature("AXValueRef", b"^{__AXValue=}", _ax["AXValueGetTypeID"]())
        el = b"^{__AXUIElement=}"
        objc.loadBundleFunctions(b, _ax, [
            ("AXUIElementCreateApplication", el + b"i", "", {"retval": {"already_cfretained": True}}),
            ("AXUIElementCopyAttributeValue", b"i" + el + b"@o^@", "",
             {"arguments": {2: {"already_cfretained": True}}}),
            ("AXUIElementSetAttributeValue", b"i" + el + b"@@"),
            ("AXUIElementPerformAction", b"i" + el + b"@"),
            # CGPoint and CGSize are both two doubles, so one signature reads either
            ("AXValueGetValue", b"Z^{__AXValue=}Io^{CGPoint=dd}"),
        ])
    return _ax[name]


def trusted() -> bool:
    return bool(_f("AXIsProcessTrusted")())


def _attr(el, name: str):
    err, val = _f("AXUIElementCopyAttributeValue")(el, name, None)
    return val if err == 0 else None


def _running(name: str):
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
    app = _running(name)
    if app is None:
        res = subprocess.run(["open", "-a", name], capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=10)
        if res.returncode != 0:
            raise AXError(f"I couldn't find an app called {name}.")
        end = time.monotonic() + 10
        while app is None and time.monotonic() < end:
            time.sleep(0.3)
            app = _running(name)
        if app is None:
            raise AXError(f"{name} did not start.")
    app.activateWithOptions_(1 << 1)        # NSApplicationActivateIgnoringOtherApps
    time.sleep(0.4)
    return app.localizedName()


def _app_el(name: str):
    app = _running(name)
    if app is None:
        raise AXError(f"{name} is not running.")
    return _f("AXUIElementCreateApplication")(app.processIdentifier())


def _label(el, role: str) -> str:
    parts = [_attr(el, "AXTitle"), _attr(el, "AXDescription")]
    val = _attr(el, "AXValue")
    if isinstance(val, str) and val != parts[0]:
        parts.append(val[:200])
    if not any(parts):
        parts.append(_attr(el, "AXHelp") or _attr(el, "AXPlaceholderValue") or _attr(el, "AXIdentifier"))
    text = " | ".join(str(p).strip() for p in parts
                      if p and str(p).strip() and not str(p).startswith("_NS:"))
    return " ".join(text.split())[:80]


def snapshot(app: str) -> dict:
    """The front window of `app` as numbered lines: [N] Role "label" (disabled)."""
    if not trusted():
        raise AXError(PERMISSION_HINT)
    root = _app_el(app)
    win = _attr(root, "AXFocusedWindow") or _attr(root, "AXMainWindow") or next(
        iter(_attr(root, "AXWindows") or []), None)
    _refs.clear()
    if win is None:
        return {"app": app, "window": "(no window open)", "elements": []}
    lines, visited = [], 0
    stack = [(win, 0)]
    while stack and len(_refs) < MAX_ELEMENTS and visited < MAX_VISITED:
        el, depth = stack.pop()
        visited += 1
        role = _attr(el, "AXRole") or ""
        if el is not win and role not in _SKIP and role not in ("AXMenuBar", "AXMenu"):
            label = _label(el, role)
            if label or role in _ACTIONABLE:
                _refs.append(el)
                off = "" if _attr(el, "AXEnabled") is not False else " (disabled)"
                lines.append(f'[{len(_refs)}] {role.removeprefix("AX")} "{label}"{off}')
        if depth < MAX_DEPTH and role not in ("AXMenuBar", "AXMenu"):
            stack.extend((c, depth + 1) for c in reversed(list(_attr(el, "AXChildren") or [])))
    return {"app": app, "window": _attr(win, "AXTitle") or "(untitled)", "elements": lines}


def _ref(n) -> object:
    try:
        return _refs[int(n) - 1]
    except (ValueError, TypeError, IndexError):
        raise AXError(f"there is no element {n} in the last snapshot") from None


def _center(el) -> tuple[float, float]:
    pos, size = _attr(el, "AXPosition"), _attr(el, "AXSize")
    if pos is None or size is None:
        raise AXError("that element has no position on screen")
    ok1, p = _f("AXValueGetValue")(pos, 1, None)      # kAXValueCGPointType
    ok2, s = _f("AXValueGetValue")(size, 2, None)     # kAXValueCGSizeType
    if not (ok1 and ok2):
        raise AXError("could not read where that element is")
    return p[0] + s[0] / 2, p[1] + s[1] / 2


def press(n) -> str:
    el = _ref(n)
    if _f("AXUIElementPerformAction")(el, "AXPress") == 0:
        return "pressed"
    import pyautogui
    x, y = _center(el)
    pyautogui.click(x, y)
    return f"clicked at {int(x)},{int(y)}"


def set_text(n, text: str, submit: bool = False) -> str:
    el = _ref(n)
    _f("AXUIElementSetAttributeValue")(el, "AXFocused", True)
    if _f("AXUIElementSetAttributeValue")(el, "AXValue", text) != 0:
        # field refuses a direct value: type it (argv, never interpolated into the script)
        res = subprocess.run(["osascript", "-e", "on run argv", "-e",
                              'tell application "System Events" to keystroke (item 1 of argv)',
                              "-e", "end run", "--", text], capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=20)
        if res.returncode != 0:
            raise AXError(res.stderr.strip() or "typing failed")
    if submit:
        key("return")
    return "typed"


def key(combo: str) -> str:
    """Press a key or shortcut in the front app, e.g. 'cmd+n', 'Return', 'shift+tab'."""
    # pyautogui.hotkey loses Command on recent macOS (cmd+w typed a bare "w"): post the key
    # with its modifier flags set instead
    import Quartz
    from pyautogui._pyautogui_osx import keyboardMapping
    flags = {"command": Quartz.kCGEventFlagMaskCommand, "option": Quartz.kCGEventFlagMaskAlternate,
             "ctrl": Quartz.kCGEventFlagMaskControl, "shift": Quartz.kCGEventFlagMaskShift}
    parts = [_KEYS.get(p, p) for p in (p.strip().lower() for p in combo.split("+")) if p]
    if not parts or parts[-1] not in keyboardMapping:
        raise AXError(f"unknown key {combo!r}")
    mask = 0
    for mod in parts[:-1]:
        if mod not in flags:
            raise AXError(f"unknown modifier {mod!r}")
        mask |= flags[mod]
    for down in (True, False):
        ev = Quartz.CGEventCreateKeyboardEvent(None, keyboardMapping[parts[-1]], down)
        Quartz.CGEventSetFlags(ev, mask)
        Quartz.CGEventPost(Quartz.kCGHIDEventTap, ev)
        time.sleep(0.03)
    return f"pressed {combo}"


def _title(s: str) -> str:
    return s.replace("…", "").replace("...", "").strip().lower()


def menu(app: str, path: str) -> str:
    """Pick a menu-bar item of `app` by path, e.g. 'File > New Note'."""
    if not trusted():
        raise AXError(PERMISSION_HINT)
    names = [p.strip() for p in path.split(">") if p.strip()]
    level = _attr(_app_el(app), "AXMenuBar")
    for i, name in enumerate(names):
        items = list(_attr(level, "AXChildren") or []) if level is not None else []
        hit = next((it for it in items if _title(_attr(it, "AXTitle") or "") == _title(name)), None)
        if hit is None:
            have = ", ".join(t for t in ((_attr(it, "AXTitle") or "") for it in items) if t)
            raise AXError(f"no menu item {name!r}; there is: {have[:300]}")
        if i == len(names) - 1:
            if _f("AXUIElementPerformAction")(hit, "AXPress") != 0:
                raise AXError(f"{name!r} could not be chosen (disabled?)")
            return f"chose {path}"
        level = next(iter(_attr(hit, "AXChildren") or []), None)    # its AXMenu
    raise AXError("empty menu path")
