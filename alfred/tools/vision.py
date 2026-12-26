"""Vision tools: look at the screen or the camera, find a control on screen."""
from __future__ import annotations

import difflib
import re
import threading
import time

from alfred.tools import S, ToolContext, ToolError, ToolResult, arg_str, tool

COOLDOWN_S = 4.0       # a second look inside this window is the model repeating itself
MATCH_MIN = 0.80
_clock = time.monotonic
_lock = threading.Lock()
_last_capture = [float("-inf")]


@tool(
    name="screen_process",
    description="Captures the screen or the webcam so you can see it. Call this whenever the "
                "user asks what is on screen, what you see, or to look at the camera; you "
                "cannot see anything without it. The image arrives right after the result.",
    params={"angle": S("screen | camera. Default: screen"),
            "text": S("The question or instruction about the captured image")},
    required=["text"],
)
def screen_process(args: dict, ctx: ToolContext) -> ToolResult | str:
    camera = arg_str(args, "angle", "screen").lower() in ("camera", "webcam", "cam")
    question = arg_str(args, "text") or "What do you see?"
    vision = ctx.services.need("vision")
    with _lock:
        now = _clock()
        if now - _last_capture[0] < COOLDOWN_S:
            return ("The image from a moment ago is already attached. "
                    "Answer from that one; no new capture was taken.")
        _last_capture[0] = now
    try:
        shot = vision.camera() if camera else vision.screen()
    except Exception:
        _last_capture[0] = float("-inf")      # a failed look must not block the retry
        raise
    source = "Camera" if camera else "Screen"
    return ToolResult(
        f"[VISION_ACTIVE] {source} captured and attached to this same exchange. Do not "
        "acknowledge and do not answer yet: the image is arriving with this result. Reply "
        "once, from what you actually see in it.",
        image=shot.jpeg,
        image_note="\n\n".join(p for p in (shot.context, shot.note, question) if p))


@tool(
    name="close_camera",
    description="Turns the camera off. Call when the user says, in any language, close the "
                "camera, stop the camera or turn the camera off.",
)
def close_camera(args: dict, ctx: ToolContext) -> str:
    return ctx.services.need("vision").close_camera()


def _similarity(query: str, candidate: str) -> float:
    q, c = query.lower().strip(), candidate.lower().strip()
    if not q or not c:
        return 0.0
    if q == c:
        return 1.0
    if q in re.split(r"\W+", c):
        return 0.98
    if q in c and len(q) >= 3:      # 'ok' inside 'book' is not the OK button
        return max(0.85, 0.92 * len(q) / len(c))
    return difflib.SequenceMatcher(None, q, c).ratio()


def _grid_point(answer: object) -> str | None:
    """'x,y' from the model's [y, x] on a 0-1000 grid."""
    if not isinstance(answer, (list, tuple)) or len(answer) != 2:
        return None
    try:
        y, x = (min(max(float(v) / 1000.0, 0.0), 1.0) for v in answer)
    except (TypeError, ValueError):
        return None
    return f"{x:.4f},{y:.4f}"


@tool(
    name="screen_find",
    description="Finds a button, menu, label or icon on the screen and returns its centre as "
                "'x,y' fractions of the screen (0 to 1), or NOT_FOUND. Use before clicking "
                "something by name.",
    params={"target": S("Name or text of the element to locate, e.g. 'Save', 'Settings'")},
    required=["target"],
)
def screen_find(args: dict, ctx: ToolContext) -> str:
    target = arg_str(args, "target") or arg_str(args, "description")
    if not target:
        raise ToolError("Tell me what to look for on screen.")
    vision = ctx.services.need("vision")
    shot = vision.screen()
    best = max(vision.ocr(shot.jpeg), key=lambda hit: _similarity(target, hit[0]), default=None)
    if best is not None and _similarity(target, best[0]) >= MATCH_MIN:
        _, x, y, w, h = best
        return f"{x + w / 2:.4f},{y + h / 2:.4f}"
    llm = ctx.services.llm
    if llm is None:
        return "NOT_FOUND"
    # A 0-1000 grid, not pixels: asked for pixels of a large capture the model answers far off.
    answer = llm.json(
        f"Locate the UI element or label: '{target}'. Reply ONLY with JSON: its centre as "
        "[y, x], both normalised to 0-1000, or null if it is not visible.",
        parts=[(shot.jpeg, "image/jpeg")], timeout_s=10.0)
    return _grid_point(answer) or "NOT_FOUND"
