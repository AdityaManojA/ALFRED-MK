"""Time tools: schedule_task, reminder (both on the scheduler's ledger) and timer."""
from __future__ import annotations

import datetime as dt
import difflib
import json
import re
import threading
import time
from pathlib import Path

from alfred.tools import B, N, S, ToolContext, ToolError, arg_bool, arg_num, arg_str, choice, tool

_IN = re.compile(r"\bin\s+(\d+)\s*(seconds?|secs?|minutes?|mins?|hours?|hrs?)\b", re.I)
_AT = re.compile(r"\b(every\s*day\s+)?at\s+(\d{1,2})(?::(\d{2}))?\s*(a\.?m\.?|p\.?m\.?)?(?!\w)",
                 re.I)
_PREFIX = re.compile(r"^.*?\b(?:remind|tell)\s+me\s+(?:to\s+|that\s+)?", re.I)
_UNIT = {"s": 1, "m": 60, "h": 3600}


def _now() -> dt.datetime:
    return dt.datetime.now()


def parse_schedule(text: str, now: dt.datetime) -> tuple[dt.datetime, str, str] | None:
    """'in N seconds/minutes/hours' or '[every day] at H[:MM] [am|pm]' ->
    (when, 'once' | 'daily', what is left of the sentence). None when no time is found."""
    m = _IN.search(text)
    if m:
        try:
            when = now + dt.timedelta(seconds=int(m.group(1)) * _UNIT[m.group(2)[0].lower()])
        except OverflowError:            # 'in 99999999999 hours'
            return None
        recurrence = "once"
    else:
        m = _AT.search(text)
        if not m:
            return None
        hour, minute = int(m.group(2)), int(m.group(3) or 0)
        half = (m.group(4) or "").replace(".", "").lower()
        if minute > 59 or hour > 23 or (half and not 1 <= hour <= 12):
            return None
        if half:
            hour = hour % 12 + (12 if half == "pm" else 0)
        when = now.replace(hour=hour, minute=minute, second=0, microsecond=0)
        if when <= now:
            when += dt.timedelta(days=1)
        recurrence = "daily" if m.group(1) or re.search(r"\bevery\s*day\b", text, re.I) else "once"
    rest = re.sub(r"\bevery\s*day\b", "", text[:m.start()] + " " + text[m.end():], flags=re.I)
    rest = re.sub(r"^\s*(?:to|that)\s+", "", _PREFIX.sub("", rest.strip(" .,")), flags=re.I)
    return when, recurrence, " ".join(rest.split()).strip(" .,")


def _spoken_when(when: dt.datetime, now: dt.datetime) -> str:
    clock = f"{when.hour % 12 or 12}:{when.minute:02d} {'AM' if when.hour < 12 else 'PM'}"
    days = (when.date() - now.date()).days
    day = "today" if days == 0 else "tomorrow" if days == 1 else f"{when:%B} {when.day}"
    return f"{day} at {clock}"


def stale_plists() -> list[Path]:
    """Launch agents the previous version left behind, one per old reminder. Listed
    only: nothing here deletes them."""
    try:
        agents = Path.home() / "Library" / "LaunchAgents"
        return sorted(agents.glob("com.alfred.reminder.*.plist"))
    except OSError:
        return []


@tool(
    name="schedule_task",
    description="Sets a spoken reminder from a phrase: 'in 10 minutes', 'at 23:35', 'at 7 pm', "
                "'every day at 8:00 AM'. Put the whole request in text. With "
                "action_type='macro' it instead schedules pasting paste_text into target_app, "
                "which still asks for confirmation on screen when it is due.",
    params={
        "text": S("What to say, with the time: 'in 20 minutes to call Sam'."),
        "schedule": S("The time phrase alone, when it is not part of text."),
        "action_type": S("Use 'macro' for a paste-and-run automation."),
        "target_app": S("Macro: application or window-title keyword."),
        "target_tab": S("Macro: optional browser tab-title keyword."),
        "paste_text": S("Macro: text pasted once the target has focus."),
        "hit_run": B("Macro: press Enter after the paste. Default true."),
    },
)
def schedule_task(args: dict, ctx: ToolContext) -> str:
    text, phrase = arg_str(args, "text"), arg_str(args, "schedule")
    now = _now()
    parsed = parse_schedule(phrase, now) if phrase else None
    # the time came from 'schedule': text may still repeat it, or start with 'remind me to'
    message = (parse_schedule(text, now) or (None, "", _PREFIX.sub("", text)))[2] or text
    if parsed is None:
        parsed = parse_schedule(text, now)
        if parsed is None:
            raise ToolError("I need a time such as 'in 10 minutes', 'at 7:30 pm' or "
                            "'every day at 8 am'.")
        message = parsed[2]
    when, recurrence, _ = parsed
    scheduler = ctx.services.need("scheduler")
    said = _spoken_when(when, now)
    said = ("Every day at " + said.split(" at ")[1] if recurrence == "daily"
            else said[0].upper() + said[1:])
    if arg_str(args, "action_type").lower() == "macro" or arg_str(args, "paste_text"):
        payload = {"target_app": arg_str(args, "target_app"),
                   "target_tab": arg_str(args, "target_tab"),
                   "paste_text": arg_str(args, "paste_text"),
                   "hit_run": arg_bool(args, "hit_run", True)}
        if not (payload["target_app"] or payload["target_tab"]) or not payload["paste_text"]:
            raise ToolError("A macro needs a target app and the text to paste.")
        scheduler.add("scheduled macro", when, recurrence=recurrence, action_type="macro",
                      payload=json.dumps(payload))
        return f"Macro scheduled. {said}, it will ask for confirmation on screen before it runs."
    if not message:
        raise ToolError("What should the reminder say?")
    scheduler.add("voice reminder", when, recurrence=recurrence, action_type="reminder",
                  payload=message)
    return f"Reminder set. {said}: {message}."


@tool(
    name="reminder",
    description="Sets a spoken reminder for an exact date and time that you worked out "
                "yourself. For 'in ten minutes' or 'every day at eight' use schedule_task.",
    params={
        "date": S("Date as YYYY-MM-DD."),
        "time": S("Time as HH:MM, 24 hour."),
        "message": S("What to remind the user of."),
    },
    required=["date", "time", "message"],
)
def reminder(args: dict, ctx: ToolContext) -> str:
    stamp = f"{arg_str(args, 'date')} {arg_str(args, 'time')}"
    when = None
    for fmt in ("%Y-%m-%d %H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %I:%M %p"):
        try:
            when = dt.datetime.strptime(stamp, fmt)
            break
        except ValueError:
            continue
    if when is None:
        raise ToolError("I could not read that date or time. Use YYYY-MM-DD and HH:MM.")
    now = _now()
    if when <= now:
        raise ToolError("That time has already passed.")
    message = arg_str(args, "message")[:200]
    if not message:
        raise ToolError("What should the reminder say?")
    ctx.services.need("scheduler").add("reminder", when, action_type="reminder", payload=message)
    out = f"Reminder set for {_spoken_when(when, now)}."
    old = len(stale_plists())
    if old:
        out += (f" Note: {old} reminder file{'s' if old != 1 else ''} from the previous version "
                "remain in Library, LaunchAgents, named com.alfred.reminder. They can repeat "
                "old reminders and are safe to delete by hand.")
    return out


# ---- timers -------------------------------------------------------------------
# shortcut: timers live in memory and end with the app; put them on the scheduler
# ledger if they must survive a restart.
_timers: dict[str, tuple[threading.Timer, float]] = {}
_watch: list[float] = []          # [start] while the stopwatch runs
_lock = threading.Lock()
_Timer = threading.Timer          # tests swap these two
_mono = time.monotonic


def spoken(seconds: float) -> str:
    s = max(0, round(seconds))
    parts = [(s // 3600, "hour"), (s % 3600 // 60, "minute"), (s % 60, "second")]
    return " ".join(f"{n} {unit}{'' if n == 1 else 's'}" for n, unit in parts if n) or "0 seconds"


def _match(label: str) -> list[str]:
    """Running timers a spoken label can mean: exact, then part of the name, then close."""
    if not label:
        return list(_timers)
    if label in _timers:
        return [label]
    return ([k for k in _timers if label in k or k in label]
            or difflib.get_close_matches(label, list(_timers), n=3, cutoff=0.6))


@tool(
    name="timer",
    description="Countdown timers (several at once, each with a label) and a stopwatch: 'set a "
                "timer for ten minutes', 'pasta timer', 'how long is left', 'cancel the pasta "
                "timer'. Use schedule_task for a reminder with a message or a clock time.",
    params={
        "action": S("start | cancel | status | stopwatch_start | stopwatch_stop"),
        "seconds": N("Length in seconds, for start."),
        "label": S("Short name such as 'pasta'."),
        "all": B("With cancel: cancel every timer."),
    },
    required=["action"],
    repeat=5,
)
def timer(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action",
                    ("start", "cancel", "status", "stopwatch_start", "stopwatch_stop"))
    # 'pasta timer' and 'pasta' are the same timer; a bare 'timer' is the unnamed one
    label = re.sub(r"\s*\btimers?$", "", arg_str(args, "label").lower()).strip()

    if action == "start":
        seconds = arg_num(args, "seconds")
        if not 1 <= seconds <= 86400:
            raise ToolError("A timer needs a length between one second and 24 hours.")
        with _lock:
            key, n = label or "timer", 2
            while key in _timers:
                key, n = f"{label or 'timer'} {n}", n + 1

            def ring() -> None:
                with _lock:
                    if _timers.get(key, (None,))[0] is not t:
                        return           # cancelled or replaced: stay silent
                    del _timers[key]
                ctx.toast(f"Time's up: {key}")
                ctx.say(f"The {key} timer is finished." if label else "The timer is finished.",
                        key=f"timer:{key}")

            t = _Timer(seconds, ring)
            t.daemon = True
            _timers[key] = (t, _mono() + seconds)
            t.start()
        return f"Started '{key}' for {spoken(seconds)}."

    if action == "cancel":
        every = label == "all" or arg_bool(args, "all")
        with _lock:
            keys = _match("" if every else label)
            if not keys:
                return "No such timer is running."
            if len(keys) > 1 and not every:
                return f"Several are running: {', '.join(keys)}. Which one?"
            for k in keys:
                _timers.pop(k)[0].cancel()
        return "Cancelled." if len(keys) == 1 else f"Cancelled {len(keys)} timers."

    if action == "status":
        now = _mono()
        with _lock:
            lines = [f"{k}: {spoken(end - now)} left" for k, (_, end) in _timers.items()]
            if _watch:
                lines.append(f"stopwatch: {spoken(now - _watch[0])}")
        return "; ".join(lines) or "No timers are running."

    with _lock:
        if action == "stopwatch_start":
            _watch[:] = [_mono()]
            return "Stopwatch started."
        if not _watch:
            return "The stopwatch is not running."
        return f"Stopped at {spoken(_mono() - _watch.pop())}."
