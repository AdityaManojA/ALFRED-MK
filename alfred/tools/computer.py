"""Computer tools: system settings, keyboard and mouse, window placement, opening apps.
Every OS call goes through ctx.platform."""
from __future__ import annotations

import difflib
import re
import time
from pathlib import Path

from alfred import AlfredError, guard, store
from alfred.bus import SetMuted
from alfred.platform import PlatformError
from alfred.tools import B, I, N, S, ToolContext, arg_bool, arg_int, arg_num, arg_str, tool

STEP = 10            # percent per volume_up / brightness_up
MAX_WAIT_S = 5.0
MATCH_MIN = 0.80     # OCR text similarity that counts as "found"


def _h(*keys: str) -> tuple:
    return ("hotkey", *keys)


# action -> one platform call (method, *args), or a pair (macOS call, call elsewhere).
# None in a pair means that system has no such shortcut.
_TABLE: dict[str, tuple] = {
    "mute": ("set_output_muted", True),
    "unmute": ("set_output_muted", False),
    "brightness_up": ("brightness", STEP),
    "brightness_down": ("brightness", -STEP),
    "sleep_display": ("power", "sleep_display"),
    "screen_off": ("power", "sleep_display"),
    "lock_screen": ("power", "lock"),
    "restart": ("power", "restart"),
    "shutdown": ("power", "shutdown"),
    "toggle_wifi": ("toggle", "wifi"),
    "dark_mode": ("toggle", "dark_mode"),
    "pause_video": ("press", "space"),
    "play_pause": ("press", "space"),
    "close_app": (_h("mod", "q"), _h("alt", "f4")),
    "close_window": _h("mod", "w"),
    "full_screen": (_h("ctrl", "command", "f"), ("press", "f11")),
    "fullscreen": (_h("ctrl", "command", "f"), ("press", "f11")),
    "minimize": (_h("mod", "m"), _h("win", "down")),
    "maximize": (_h("ctrl", "command", "f"), _h("win", "up")),
    "snap_left": (None, _h("win", "left")),
    "snap_right": (None, _h("win", "right")),
    "switch_window": (_h("mod", "tab"), _h("alt", "tab")),
    "show_desktop": (_h("fn", "f11"), _h("win", "d")),
    "task_manager": (("open_app", "Activity Monitor"), _h("ctrl", "shift", "esc")),
    "focus_search": _h("mod", "l"),
    "refresh_page": _h("mod", "r"),
    "reload": _h("mod", "r"),
    "close_tab": _h("mod", "w"),
    "new_tab": _h("mod", "t"),
    "reopen_tab": _h("mod", "shift", "t"),
    "reopen_closed_tab": _h("mod", "shift", "t"),
    "next_tab": _h("ctrl", "tab"),
    "prev_tab": _h("ctrl", "shift", "tab"),
    # cmd+[ and cmd+]: cmd+arrow would move the caret inside a text field
    "go_back": (_h("mod", "["), _h("alt", "left")),
    "go_forward": (_h("mod", "]"), _h("alt", "right")),
    "zoom_in": _h("mod", "="),
    "zoom_out": _h("mod", "-"),
    "zoom_reset": _h("mod", "0"),
    "find_on_page": _h("mod", "f"),
    "scroll_top": (_h("mod", "up"), _h("ctrl", "home")),
    "scroll_bottom": (_h("mod", "down"), _h("ctrl", "end")),
    "page_up": ("press", "pageup"),
    "page_down": ("press", "pagedown"),
    "copy": _h("mod", "c"),
    "paste": _h("mod", "v"),
    "cut": _h("mod", "x"),
    "undo": _h("mod", "z"),
    "redo": (_h("mod", "shift", "z"), _h("ctrl", "y")),
    "select_all": _h("mod", "a"),
    "save": _h("mod", "s"),
    "enter": ("press", "enter"),
    "escape": ("press", "escape"),
    "screenshot": (_h("mod", "shift", "3"), _h("win", "shift", "s")),
    "open_settings": (("open_app", "System Settings"), _h("win", "i")),
    "open_run": (_h("mod", "space"), _h("win", "r")),
}
_MIC = {"mute_mic": True, "mute_microphone": True, "mute_me": True, "unmute_mic": False,
        "toggle_mic": None}
_HANDLED = ("volume_up", "volume_down", "volume_set", "scroll_up", "scroll_down", "press_key",
            "type_text", "file_explorer")
_KNOWN = frozenset(_TABLE) | frozenset(_MIC) | frozenset(_HANDLED)
_PLACE = {"snap_left": "left", "snap_right": "right", "minimize": "minimize",
          "maximize": "maximize"}
_GATED = {
    "restart": ("Restart this computer", "Anything unsaved will be lost.",
                " The computer restarts in 10 seconds.", "Restarting the computer."),
    "shutdown": ("Shut this computer down", "Anything unsaved will be lost.",
                 " The computer powers off in 10 seconds.", "Shutting the computer down."),
    "toggle_wifi": ("Switch WiFi off or on",
                    "If this switches WiFi off, Alfred loses its connection and cannot "
                    "switch it back on by voice.", "", ""),
}
_ALIASES = {
    "reopen_tab": ("reopen tab", "reopen closed tab", "undo close tab"),
    "close_tab": ("close tab", "close this tab", "shut this tab", "kill tab",
                  "close active tab"),
    "new_tab": ("open a tab", "open new tab"),
    "volume_up": ("louder", "raise volume", "turn it up", "increase volume"),
    "volume_down": ("quieter", "lower volume", "turn it down", "decrease volume"),
    "mute": ("silence", "sound off", "no sound"),
    "mute_mic": ("mute my mic", "mute mic", "mute microphone", "mute myself", "mute me",
                 "silence mic", "stop listening"),
    "unmute_mic": ("unmute my mic", "unmute mic", "unmute microphone", "unmute myself",
                   "unmute me", "start listening"),
    "toggle_mic": ("toggle mic", "toggle microphone"),
    "unmute": ("sound on", "sound back on"),
    "brightness_up": ("brighter", "raise brightness", "increase brightness"),
    "brightness_down": ("dimmer", "dim", "lower brightness", "decrease brightness"),
    "close_window": ("close this", "close it"),
    "full_screen": ("fullscreen", "maximise screen"),
    "show_desktop": ("minimise everything", "go to desktop"),
    "lock_screen": ("lock", "lock the pc", "lock computer"),
    "sleep_display": ("screen off", "turn off the screen", "display off"),
    "dark_mode": ("night mode", "light mode", "toggle theme"),
    "toggle_wifi": ("wifi", "wi-fi", "internet off", "internet on"),
    "task_manager": ("processes", "task list"),
    "screenshot": ("capture screen", "take a screenshot", "snip"),
    "refresh_page": ("refresh", "reload page"),
    "shutdown": ("power off", "turn off the computer", "switch off the pc"),
    "restart": ("reboot", "restart the pc"),
}
_VOLUME_WORD = re.compile(r"\b(volume|sound|sesi?|lautst\w+|громкость)\b")
_FOCUS_WORD = ("tab", "on this", "stay on", "keep me in", "this app", "on app")


def _normalise(text: str) -> str:
    return (text or "").strip().lower().replace("-", "_").replace(" ", "_")


def _detect_action(description: str) -> dict:
    """Resolve free text to an action name without a model call.
    {"action": name or "", "value": number or None}."""
    norm = _normalise(description)
    none = {"action": "", "value": None}
    if not norm:
        return none
    if norm in _KNOWN:
        return {"action": norm, "value": None}
    low = norm.replace("_", " ")
    num = re.search(r"\d{1,3}", low)
    if num and _VOLUME_WORD.search(low):
        return {"action": "volume_set", "value": min(100, int(num.group()))}
    # "lock on this tab" is a focus-mode request; it must never lock the screen
    if any(k in low for k in _FOCUS_WORD) and any(k in low for k in ("lock", "stay", "keep")):
        return none
    for action, phrases in _ALIASES.items():
        if action == "close_window" and "tab" in low:
            continue
        if any(re.search(rf"(?<!\w){re.escape(_normalise(p).replace('_', ' '))}(?!\w)", low)
               for p in phrases):
            return {"action": action, "value": None}
    close = difflib.get_close_matches(norm, sorted(_KNOWN), n=1, cutoff=0.72)
    if close:
        return {"action": close[0], "value": None}
    for action in sorted(_KNOWN, key=len, reverse=True):
        if len(action) > 4 and len(norm) > 4 and (action in norm or norm in action):
            return {"action": action, "value": None}
    return none


def _suggest(description: str) -> str:
    near = difflib.get_close_matches(_normalise(description), sorted(_KNOWN), n=5, cutoff=0.3)
    hint = ", ".join(near or sorted(_KNOWN)[:12])
    return (f"I could not match '{description}' to a computer action. Call computer_settings "
            f"again with an exact action from: {hint}.")


def _run(ctx: ToolContext, entry: tuple | None) -> object:
    """Make the platform call of one table entry."""
    if entry and (entry[0] is None or isinstance(entry[0], tuple)):
        entry = entry[0 if ctx.platform.name == "mac" else 1]
    if entry is None:
        raise PlatformError()
    return getattr(ctx.platform, entry[0])(*entry[1:])


def _set_volume(ctx: ToolContext, target: int) -> str:
    target = max(0, min(100, target))
    before = ctx.platform.get_volume()
    ctx.platform.set_volume(target)
    if before is not None and before != target:
        store.push_undo(f"volume {before}% to {target}%",
                        lambda: (ctx.platform.set_volume(before), f"Volume back to {before}%.")[1])
    return f"Volume set to {target}%."


def _mic(ctx: ToolContext, want: bool | None) -> str:
    if want is None:
        session = getattr(ctx.services, "session", None)
        want = not (session is not None and session.state() == "muted")
    ctx.bus.publish(SetMuted(want))
    return "Microphone muted." if want else "Microphone unmuted."


@tool(
    name="computer_settings",
    description="One computer control command: volume, brightness, window and tab shortcuts, "
                "zoom, scrolling, copy and paste, typing, screenshots, lock screen, dark mode, "
                "WiFi, restart, shutdown. restart, shutdown and toggle_wifi put a confirmation "
                "on screen and do not happen until the user presses it. Volume, brightness and "
                "dark mode can be reversed with the undo tool.",
    params={
        "action": S(
            "The exact action. Prefer this over description. One of: volume_up | volume_down | "
            "volume_set | mute | unmute | mute_mic | unmute_mic | toggle_mic | brightness_up | "
            "brightness_down | sleep_display | pause_video | close_app | close_window | "
            "full_screen | minimize | maximize | snap_left | snap_right | switch_window | "
            "show_desktop | task_manager | focus_search | refresh_page | close_tab | new_tab | "
            "next_tab | prev_tab | go_back | go_forward | zoom_in | zoom_out | zoom_reset | "
            "find_on_page | scroll_up | scroll_down | scroll_top | scroll_bottom | page_up | "
            "page_down | copy | paste | cut | undo | redo | select_all | save | enter | escape | "
            "press_key | type_text | screenshot | lock_screen | open_settings | file_explorer | "
            "open_run | dark_mode | toggle_wifi | restart | shutdown"),
        "description": S("Fallback only, when no action name above fits. Resolved locally."),
        "value": S("Optional value: volume level 0-100, text to type, key name, scroll steps."),
    },
    repeat=5,
)
def computer_settings(args: dict, ctx: ToolContext) -> str:
    asked = arg_str(args, "action") or arg_str(args, "description")
    found = _detect_action(arg_str(args, "action"))
    if not found["action"]:
        found = _detect_action(arg_str(args, "description"))
    action = found["action"]
    if not action:
        return _suggest(asked) if asked else "Tell me which computer action you want."
    if found["value"] is not None and not arg_str(args, "value"):
        args = {**args, "value": found["value"]}
    p = ctx.platform

    if action in _GATED:
        title, detail, on_windows, done = _GATED[action]

        def go() -> str:
            state = _run(ctx, _TABLE[action])
            return done or f"WiFi is now {state}."
        return ctx.confirm(action, title, detail + (on_windows if p.name == "windows" else ""), go)
    if action in _MIC:
        return _mic(ctx, _MIC[action])
    if action == "volume_set":
        if not arg_str(args, "value"):
            return "Tell me the volume level, from 0 to 100."
        return _set_volume(ctx, arg_int(args, "value"))
    if action in ("volume_up", "volume_down"):
        now = p.get_volume()
        if now is None:
            raise AlfredError("I could not read the current volume.")
        step = abs(arg_int(args, "value", STEP)) or STEP
        return _set_volume(ctx, now + (step if action == "volume_up" else -step))
    if action in ("scroll_up", "scroll_down"):
        steps = max(1, min(50, abs(arg_int(args, "value", 5))))
        p.scroll(steps if action == "scroll_up" else -steps)
        return "Scrolled up." if action == "scroll_up" else "Scrolled down."
    if action == "press_key":
        key = arg_str(args, "value") or arg_str(args, "key")
        if not key:
            return "No key specified."
        p.press(key.lower())
        return f"Pressed {key}."
    if action == "type_text":
        text = arg_str(args, "value") or arg_str(args, "text")
        if not text:
            return "No text provided to type."
        p.paste_text(text)
        if arg_bool(args, "press_enter"):
            p.press("enter")
        return f"Typed {len(text)} characters."
    if action == "file_explorer":
        p.open_path(str(Path.home()))
        return "Opened the home folder."
    if action in _PLACE and p.can_move_windows:
        return _place(ctx, _PLACE[action], "")

    state = _run(ctx, _TABLE[action])
    if action in ("mute", "unmute"):
        back = action == "unmute"
        store.push_undo(f"sound {action}d", lambda: (
            p.set_output_muted(back), "Sound muted again." if back else "Sound back on.")[1])
    elif action in ("brightness_up", "brightness_down"):
        # the platform cannot read brightness, so undo steps back by the same amount
        delta = -_TABLE[action][1]
        store.push_undo(f"brightness ({action})",
                        lambda: (p.brightness(delta), "Brightness stepped back.")[1])
    elif action == "dark_mode":
        store.push_undo(f"dark mode {state}",
                        lambda: (p.toggle("dark_mode"), "Theme switched back.")[1])
        return f"Dark mode is now {state}."
    return f"Done: {action.replace('_', ' ')}."


# ---- computer_control -------------------------------------------------------
def _locate(ctx: ToolContext, description: str) -> tuple[float, float] | None:
    """Centre of the described element as fractions of the screen: OCR, then the model."""
    if not description:
        raise AlfredError("Tell me what to look for on screen.")
    vision = ctx.services.need("vision")
    shot = vision.screen()
    want = description.lower().strip()

    def score(hit: tuple) -> float:
        text = str(hit[0]).lower().strip()
        if not text:
            return 0.0
        if want == text:
            return 1.0
        return 0.9 if want in text else difflib.SequenceMatcher(None, want, text).ratio()
    best = max(vision.ocr(shot.jpeg), key=score, default=None)
    if best is not None and score(best) >= MATCH_MIN:
        _, x, y, w, h = best
        return (x + w / 2, y + h / 2)
    llm = getattr(ctx.services, "llm", None)
    answer = llm.json(
        f"Locate the UI element or label: '{description}'. Reply ONLY with JSON: its centre as "
        "[y, x], both normalised to 0-1000, or null if it is not visible.",
        parts=[(shot.jpeg, "image/jpeg")], timeout_s=10.0) if llm is not None else None
    try:
        y, x = (min(max(float(v) / 1000.0, 0.0), 1.0) for v in answer)
    except (TypeError, ValueError):
        return None
    return (x, y)


def _screenshot(ctx: ToolContext, path: str) -> str:
    shot = ctx.services.need("vision").screen()
    name = f"alfred_screenshot_{time.strftime('%Y%m%d_%H%M%S')}.jpg"
    target = guard.check_write(path or f"desktop/{name}")
    if target.is_dir():
        target = target / name
    target = target.with_suffix(".jpg")      # the capture is a JPEG whatever name was asked
    if target.exists():
        raise AlfredError(f"There is already a file called {target.name} there.")
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(shot.jpeg)
    return f"Screenshot saved as {target.name} in {target.parent.name}."


def _clipboard() -> str:
    try:
        import pyperclip
        text = pyperclip.paste() or ""
    except Exception as e:
        raise AlfredError("I could not reach the clipboard.") from e
    return text if text.strip() else "The clipboard is empty."


@tool(
    name="computer_control",
    description="Direct keyboard and mouse control of the focused app: type text, click at "
                "coordinates, press keys or hotkeys, scroll, read the clipboard, save a "
                "screenshot, focus a window, and find or click something on screen by its "
                "description.",
    params={
        "action": S("type | smart_type | click | double_click | right_click | hotkey | press | "
                    "scroll | copy | paste | screenshot | wait | clear_field | focus_window | "
                    "screen_find | screen_click"),
        "text": S("Text to type or paste"),
        "x": I("X coordinate in screen points"),
        "y": I("Y coordinate in screen points"),
        "keys": S("Key combination, e.g. 'mod+c'. mod is Cmd on macOS and Ctrl elsewhere."),
        "key": S("Single key, e.g. 'enter'"),
        "direction": S("up | down | left | right"),
        "amount": I("Scroll amount (default: 3)"),
        "seconds": N("Seconds to wait, at most 5"),
        "title": S("Window title for focus_window"),
        "description": S("Element description for screen_find and screen_click"),
        "type": S("No longer used"),
        "field": S("No longer used"),
        "clear_first": B("smart_type: clear the field before typing (default: true)"),
        "path": S("Save path for screenshot. Default: the Desktop"),
    },
    required=["action"],
    repeat=10,
)
def computer_control(args: dict, ctx: ToolContext) -> str:
    action = _normalise(arg_str(args, "action"))
    p = ctx.platform
    text = arg_str(args, "text")

    if action in ("type", "smart_type"):
        if not text:
            return "No text provided to type."
        if action == "smart_type" and arg_bool(args, "clear_first", True):
            p.hotkey("mod", "a")
        p.paste_text(text)
        return f"Typed {len(text)} characters."
    if action in ("click", "left_click", "double_click", "right_click"):
        if "x" not in args or "y" not in args:
            return "I need both x and y to click."
        x, y = arg_int(args, "x"), arg_int(args, "y")
        p.click(x, y, "right" if action == "right_click" else "left",
                2 if action == "double_click" else 1)
        return f"Clicked at {x}, {y}."
    if action == "hotkey":
        keys = [k.strip().lower() for k in arg_str(args, "keys").split("+") if k.strip()]
        if not keys:
            return "No keys specified."
        p.hotkey(*["mod" if k in ("cmd", "command") else k for k in keys])
        return f"Pressed {' + '.join(keys)}."
    if action == "press":
        key = arg_str(args, "key", "enter").lower()
        p.press(key)
        return f"Pressed {key}."
    if action == "scroll":
        direction = arg_str(args, "direction", "down").lower()
        if direction not in ("up", "down", "left", "right"):
            return "The scroll direction must be up, down, left or right."
        amount = max(1, min(50, abs(arg_int(args, "amount", 3))))
        p.scroll(amount if direction in ("up", "right") else -amount,
                 direction in ("left", "right"))
        return f"Scrolled {direction}."
    if action == "copy":
        return _clipboard()
    if action == "paste":
        if text:
            p.paste_text(text)
        else:
            p.hotkey("mod", "v")
        return "Pasted."
    if action == "clear_field":
        p.hotkey("mod", "a")
        p.press("backspace")
        return "Field cleared."
    if action == "screenshot":
        return _screenshot(ctx, arg_str(args, "path"))
    if action == "wait":
        seconds = max(0.0, min(MAX_WAIT_S, arg_num(args, "seconds", 1.0)))
        ctx.cancel.wait(seconds)
        return f"Waited {seconds:g} seconds."
    if action == "focus_window":
        title = arg_str(args, "title")
        if not title:
            return "Tell me which window to focus."
        return (f"Focused {title}." if p.focus_window(title)
                else f"I could not find a window matching {title}.")
    if action in ("screen_find", "screen_click"):
        what = arg_str(args, "description")
        point = _locate(ctx, what)
        if point is None:
            return "NOT_FOUND" if action == "screen_find" else f"I could not find {what} on screen."
        if action == "screen_find":
            return f"{point[0]:.4f},{point[1]:.4f}"
        w, h = p.screen_size()
        if not w or not h:
            raise AlfredError("I could not read the screen size.")
        p.click(round(point[0] * w), round(point[1] * h))
        return f"Clicked {what}."
    if action in ("random_data", "user_data"):
        return ("Filling in generated or remembered personal data is no longer supported. "
                "Give me the exact text to type instead.")
    if action in ("move", "drag"):
        return "Moving the pointer without clicking is no longer supported."
    return f"Unknown computer_control action '{action}'."


# ---- window_manager ---------------------------------------------------------
_PLACES = {"left": "the left half", "right": "the right half", "top": "the top half",
           "bottom": "the bottom half", "top_left": "the top left quarter",
           "top_right": "the top right quarter", "bottom_left": "the bottom left quarter",
           "bottom_right": "the bottom right quarter"}
_STATES = {"maximize": "maximize", "maximise": "maximize", "fullscreen": "maximize",
           "minimize": "minimize", "minimise": "minimize", "restore": "restore",
           "unmaximize": "restore", "unmaximise": "restore"}
_NO_WINDOWS = "Moving windows is not available on this system."


def _frame(place: str, sw: int, sh: int) -> tuple[int, int, int, int]:
    """x, y, w, h of a half or quarter of a screen of sw by sh."""
    hw, hh = sw // 2, sh // 2
    right, bottom = "right" in place, "bottom" in place
    w = sw if place in ("top", "bottom") else (sw - hw if right else hw)
    h = sh if place in ("left", "right") else (sh - hh if bottom else hh)
    return (hw if right else 0, hh if bottom else 0, w, h)


def _screen(ctx: ToolContext) -> tuple[int, int]:
    # shortcut: full screen size, so the menu bar or taskbar strip is not subtracted;
    # upgrade when Platform exposes the work area.
    sw, sh = ctx.platform.screen_size()
    if not sw or not sh:
        raise AlfredError("I could not read the screen size.")
    return sw, sh


def _window(ctx: ToolContext, name: str) -> dict:
    wins = ctx.platform.windows()
    if name:
        want = name.lower()
        hit = next((w for w in wins
                    if want in f"{w.get('title', '')} {w.get('app', '')}".lower()), None)
        if hit is None:
            raise AlfredError(f"I could not find a window matching {name}.")
        return hit
    app, title = ctx.platform.frontmost()
    mine = [w for w in wins if app and w.get("app") == app]
    hit = next((w for w in mine if w.get("title") == title), mine[0] if mine else None)
    if hit is None:
        raise AlfredError("I could not tell which window is focused.")
    return hit


def _place(ctx: ToolContext, action: str, name: str, width: int = 0, height: int = 0) -> str:
    win = _window(ctx, name)
    label = win.get("title") or win.get("app") or "the window"
    if action in _STATES:
        ctx.platform.window_state(win["id"], _STATES[action])
        return f"{label}: {_STATES[action]}d."
    if action in _PLACES:
        ctx.platform.move_window(win["id"], *_frame(action, *_screen(ctx)))
        return f"Moved {label} to {_PLACES[action]}."
    w, h = width or int(win.get("w", 0)), height or int(win.get("h", 0))
    if action == "resize":
        ctx.platform.move_window(win["id"], int(win.get("x", 0)), int(win.get("y", 0)), w, h)
        return f"Resized {label} to {w} by {h}."
    sw, sh = _screen(ctx)
    ctx.platform.move_window(win["id"], max(0, (sw - w) // 2), max(0, (sh - h) // 2), w, h)
    return f"Centred {label}."


@tool(
    name="window_manager",
    description="Snap, resize, maximise, minimise, restore, centre or tile open windows. With "
                "no window given it acts on the focused window.",
    params={
        "action": S("list | snap_left | snap_right | snap_top | snap_bottom | top_left | "
                    "top_right | bottom_left | bottom_right | fullscreen | minimise | restore | "
                    "tile | centre | resize"),
        "window": S("Partial window title or app name. Omit to act on the focused window."),
        "second_window": S("Second window title for the tile action."),
        "width": I("Target width in pixels, for resize or centre."),
        "height": I("Target height in pixels, for resize or centre."),
    },
    required=["action"],
    repeat=5,
)
def window_manager(args: dict, ctx: ToolContext) -> str:
    action = _normalise(arg_str(args, "action")).removeprefix("snap_")
    action = {"center": "centre"}.get(action, action)
    if not ctx.platform.can_move_windows:
        return _NO_WINDOWS
    name = arg_str(args, "window")
    if action == "list":
        names = sorted({f"{w.get('app', '')}: {w.get('title', '')}".strip(": ")
                        for w in ctx.platform.windows()} - {""})
        return "Open windows: " + "; ".join(names[:30]) + "." if names else "No open windows found."
    if action == "tile":
        second = arg_str(args, "second_window")
        if not second:
            return "Tiling needs a second window. Tell me which one."
        _place(ctx, "left", name)
        _place(ctx, "right", second)
        return "Tiled the two windows side by side."
    if action not in (*_PLACES, *_STATES, "centre", "resize"):
        return (f"Unknown window action '{action}'. Use list, left, right, top, bottom, a "
                "corner, fullscreen, minimise, restore, centre, resize or tile.")
    return _place(ctx, action, name, max(0, arg_int(args, "width")),
                  max(0, arg_int(args, "height")))


# ---- open_app ---------------------------------------------------------------
_URL = re.compile(r"^(https?://\S+|(www\.)?[\w-]+(\.[\w-]+)*\.[a-z]{2,}(/\S*)?)$", re.I)
_NOT_A_SITE = (".app", ".exe", ".lnk")
# Opened as a website when no app of that name is installed.
_WEB = {"instagram": "instagram.com", "tiktok": "tiktok.com", "netflix": "netflix.com",
        "youtube": "youtube.com", "gmail": "mail.google.com", "twitter": "x.com", "x": "x.com",
        "facebook": "facebook.com", "linkedin": "linkedin.com", "reddit": "reddit.com",
        "chatgpt": "chatgpt.com", "claude": "claude.ai"}


@tool(
    name="open_app",
    description="Opens an application, or a website when given a web address. Use whenever "
                "the user asks to open, launch or start an app, program or site. Always call "
                "this tool; never just say it was opened.",
    params={"app_name": S("Name of the application (e.g. 'WhatsApp', 'Spotify') or a web "
                          "address (e.g. 'github.com')")},
    required=["app_name"],
)
def open_app(args: dict, ctx: ToolContext) -> str:
    name = arg_str(args, "app_name")
    if not name:
        return "No application name provided."
    if _URL.match(name) and not name.lower().endswith(_NOT_A_SITE):
        url = name if "://" in name else f"https://{name}"
        ctx.platform.open_url(url)
        return f"Opened {re.sub(r'^https?://', '', url).split('/')[0]} in the browser."
    if "://" in name:
        return "I can only open apps and web addresses."
    try:
        return f"Opened {ctx.platform.open_app(name) or name}."
    except PlatformError as e:
        site = _WEB.get(name.lower())
        if site:
            ctx.platform.open_url(f"https://{site}")
            return f"There is no {name} app here, so I opened {site} in the browser."
        return f"I could not confirm that {name} opened. {e}"
