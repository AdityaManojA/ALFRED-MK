"""
actions/app_task.py — a whole job inside a native Mac app (Notes, Finder, Mail, Music, System
Settings, Spotify, WhatsApp, ...), step by step, in one request: read the window through the
Accessibility API, choose the next step, do it, read again, until done or the user is needed.
The browser has its own tool, browser_task.
"""
from __future__ import annotations

import json
import sys

MAX_STEPS = 15

_PROMPT = """You are operating the Mac app {app} for the user to reach a goal. Reply with ONE JSON
object: the single next step.

Goal: {goal}

Steps so far:
{done}

Front window: {window}
Elements in it (number, role, "label | value"):
{elements}

Steps you can take:
{{"do":"press","ref":12}}                          press or click element 12
{{"do":"type","ref":7,"text":"...","submit":false}}  put text in field 7; submit presses Return after
{{"do":"key","keys":"cmd+n"}}                        a key or shortcut (cmd, shift, option, ctrl + a key; return, escape, tab, delete, up, down)
{{"do":"menu","path":"File > New Note"}}             choose a menu-bar item of the app
{{"do":"open","app":"Finder"}}                       switch to (or start) another app
{{"do":"done","say":"..."}}                          the goal is reached: say, in a sentence or two, what you did or found
{{"do":"ask","say":"..."}}                           you need the user: a choice or a confirmation

Rules: stop with "ask" before anything that buys, pays, sends a message or email, posts,
deletes, or types a password. Never repeat a step that just failed the same way. Menus and
shortcuts are often quicker than hunting for buttons. Answer from the window when the goal
is a question."""


def _mac(goal: str, app: str, log) -> str:
    from core import gemini
    from core.platform import mac_ax as ax

    try:
        if not ax.trusted():
            return ax.PERMISSION_HINT
        app = ax.open_app(app)      # reuses and brings forward a running app
    except (ax.AXError, OSError) as e:
        return str(e)
    done: list[str] = []
    for n in range(MAX_STEPS):
        try:
            snap = ax.snapshot(app)
        except ax.AXError as e:
            if "Accessibility" in str(e):
                return str(e)       # a setting only the user can change
            snap = {"window": f"(could not read: {e})", "elements": []}
        step = gemini.as_json(_PROMPT.format(
            app=app, goal=goal, done="\n".join(done) or "(none yet)", window=snap["window"],
            elements="\n".join(snap["elements"]) or "(none)"))
        if not isinstance(step, dict) or "do" not in step:
            return f"I could not work out the next step in {app}. " + (done[-1] if done else "")
        do = step["do"]
        if do in ("done", "ask"):
            log(f"{do}: {step.get('say', '')}")
            return step.get("say") or ("Done." if do == "done" else "I need your input.")
        try:
            if do == "press":
                res = ax.press(step["ref"])
            elif do == "type":
                res = ax.set_text(step["ref"], step.get("text", ""), bool(step.get("submit")))
            elif do == "key":
                ax.open_app(app)    # keys go to the front app: make sure it is this one
                res = ax.key(step.get("keys") or step.get("key", "return"))
            elif do == "menu":
                res = ax.menu(app, step["path"])
            elif do == "open":
                app = ax.open_app(step["app"])
                res = f"now in {app}"
            else:
                res = f"unknown step {do!r}"
        except (ax.AXError, KeyError, OSError) as e:
            res = f"failed: {e}"
        done.append(f"{n + 1}. {json.dumps(step)} -> {res}")
        log(f"step {n + 1}: {res}")
    return f"I stopped after {MAX_STEPS} steps without finishing. Last: {done[-1]}"


def app_task(parameters: dict | None = None, player=None, **_) -> str:
    params = parameters or {}
    goal = (params.get("goal") or "").strip()
    app = (params.get("app") or "").strip()
    if not goal or not app:
        return "Tell me what to do, and in which app."

    def log(text: str) -> None:
        print(f"[AppTask] {text[:160]}")
        if player:
            player.write_log(f"[app] {text[:60]}")

    if sys.platform != "darwin":    # shortcut: Mac only; Windows still has computer_control's steps
        return "Multi-step app tasks work on the Mac only so far; use computer_control step by step."
    return _mac(goal, app, log)


TOOL = {
    "name": "app_task",
    "description": (
        "Does a whole job inside a Mac app (Notes, Finder, Mail, Messages, Calendar, Music, "
        "System Settings, Spotify, WhatsApp or any other app), step after step, until it is "
        "finished: opens or switches to the app, reads its window, presses buttons, picks menu "
        "items, types text, and answers from what it sees. E.g. 'make a new note saying buy "
        "milk', 'what files are in my Downloads folder', 'play my Discover Weekly in Spotify'. "
        "Pass the user's whole request as goal; do not split it into separate calls. Not for "
        "websites (use browser_task). It stops and returns a question before buying, sending, "
        "posting, deleting or passwords."
    ),
    "parameters": {
        "type": "OBJECT",
        "properties": {
            "goal": {"type": "STRING", "description": "The user's whole request, in their words"},
            "app": {"type": "STRING", "description": "The app to work in, e.g. Notes, Finder, Spotify"},
        },
        "required": ["goal", "app"],
    },
    "handler": app_task,
}
