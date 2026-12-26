"""
actions/browser_task.py — a whole job in the user's own browser, step by step, in one request:
read the page, choose the next step, do it, read again, until the job is done or needs the user.
"""
from __future__ import annotations

import json
import sys

MAX_STEPS = 15

_PROMPT = """You are driving the user's web browser ({app}) to reach a goal. Reply with ONE JSON
object: the single next step.

Goal: {goal}

Steps so far:
{done}

Current page: {url}  ({title})
Page text (start):
{text}

Controls on the page (number, kind, "label", -> link):
{controls}

Steps you can take:
{{"do":"goto","url":"..."}}                      open a web address (for a search, a search URL is quickest)
{{"do":"click","ref":12}}                        click control 12
{{"do":"type","ref":7,"text":"...","submit":true}} fill field 7; submit sends its form
{{"do":"scroll","dir":"down"}}                   or "up", to see more
{{"do":"back"}}
{{"do":"key","key":"Enter"}}                     a real key press (Enter, Escape, Tab, Down...)
{{"do":"done","say":"..."}}                      the goal is reached: say, in a sentence or two, what you did or found
{{"do":"ask","say":"..."}}                       you need the user: a choice, a login, or a confirmation

Rules: reply "done" as soon as the goal is met; do not open or click more than it asks.
Stop with "ask" before anything that buys, pays, books, sends a message or email,
posts, deletes, or types a password. Never repeat a step that just failed the same way.
Answer from the page when the goal is a question."""


def _mac(goal: str, browser: str | None, log, start_url: str = "") -> str:
    from core import gemini
    from core.browser.platform import mac_page as page

    try:
        app = page.pick_browser(browser)
    except page.PageError as e:
        return str(e)
    try:
        page.new_tab(app)       # the job gets its own tab; the user's tabs stay as they were
    except (page.PageError, OSError) as e:
        return f"I could not open a tab in {app}: {e}"
    done: list[str] = []
    if start_url:       # saves the first model call (2-3 s) when the start is obvious
        try:
            done.append(f"0. opened {start_url} -> {page.goto(app, start_url)}")
        except (page.PageError, OSError) as e:
            done.append(f"0. opening {start_url} failed: {e}")
    for n in range(MAX_STEPS):
        try:
            snap = page.snapshot(app)
        except page.PageError as e:
            if "Apple Events" in str(e) or "Automation" in str(e):
                return str(e)       # a setting only the user can change
            snap = {"url": "(empty tab)", "title": "", "text": "", "controls": []}
        step = gemini.as_json(_PROMPT.format(
            app=app, goal=goal, done="\n".join(done) or "(none yet)", url=snap["url"],
            title=snap["title"], text=snap["text"], controls="\n".join(snap["controls"]) or "(none)"))
        if not isinstance(step, dict) or "do" not in step:
            return "I could not work out the next step in the browser. " + (done[-1] if done else "")
        do = step["do"]
        if do in ("done", "ask"):
            log(f"{do}: {step.get('say', '')}")
            return step.get("say") or ("Done." if do == "done" else "I need your input.")
        try:
            if do == "goto":
                res = page.goto(app, step["url"])
            elif do == "click":
                res = page.click(app, step["ref"])
            elif do == "type":
                res = page.type_text(app, step.get("ref"), step.get("text", ""), bool(step.get("submit")))
            elif do == "scroll":
                res = page.scroll(app, step.get("dir", "down"))
            elif do == "back":
                res = page.history(app, "back")
            elif do == "key":
                res = page.press(app, step.get("key", "Enter"))
            else:
                res = f"unknown step {do!r}"
        except (page.PageError, KeyError, OSError) as e:
            res = f"failed: {e}"
        done.append(f"{n + 1}. {json.dumps(step)} -> {res}")
        log(f"step {n + 1}: {res}")
    return f"I stopped after {MAX_STEPS} steps without finishing. Last: {done[-1]}"


def browser_task(parameters: dict | None = None, player=None, **_) -> str:
    params = parameters or {}
    goal = (params.get("goal") or "").strip()
    if not goal:
        return "Tell me what to do in the browser."

    def log(text: str) -> None:
        print(f"[BrowserTask] {text[:160]}")
        if player:
            player.write_log(f"[browser] {text[:60]}")

    if sys.platform != "darwin":    # shortcut: Mac only; Windows still has browser_control's steps
        return "Multi-step browser tasks work on the Mac only so far; use browser_control step by step."
    return _mac(goal, params.get("browser"), log, (params.get("start_url") or "").strip())


TOOL = {
    "name": "browser_task",
    "description": (
        "Does a whole job in the user's own browser (their Safari, Chrome, Brave or Edge, "
        "signed in as them), step after step, until it is finished: search, open results, "
        "click, fill forms, read pages and answer from them. Use this for anything that needs "
        "more than opening one page, e.g. 'search flights to Delhi and open the cheapest', "
        "'open my last YouTube video and like it', 'what's the top story on Hacker News'. "
        "Pass the user's whole request as goal; do not split it into separate calls. "
        "It stops and returns a question before buying, sending, posting, deleting or passwords."
    ),
    "parameters": {
        "type": "OBJECT",
        "properties": {
            "goal": {"type": "STRING", "description": "The user's whole request, in their words"},
            "start_url": {"type": "STRING",
                          "description": "The page to begin on when it is obvious: a site "
                                         "(news.ycombinator.com) or a search URL (https://www.google.com/search?q=...). Omit if unsure"},
            "browser": {"type": "STRING",
                        "description": "safari | chrome | brave | edge. Only when the user names one; omit to use their default browser"},
        },
        "required": ["goal"],
    },
    "handler": browser_task,
}
