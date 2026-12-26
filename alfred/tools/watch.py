"""Watch and focus tools: news topics, screen watches, focus sessions."""
from __future__ import annotations

from alfred.tools import B, I, N, S, ToolContext, ToolError, arg_bool, arg_int, arg_num, \
    arg_str, tool

_DEFAULT_GOAL = "the task on screen has finished"


def _action(args: dict, table: dict[str, tuple[str, ...]]) -> str:
    """The canonical action for what the model sent; legacy accepted many spellings."""
    said = arg_str(args, "action").lower().replace(" ", "_").replace("-", "_")
    for name, aliases in table.items():
        if said == name or said in aliases:
            return name
    raise ToolError(f"Unknown action '{said}'. Use one of: {', '.join(table)}.")


@tool(
    name="manage_monitor",
    description="News topics checked once a day, with a spoken alert when the top headline "
                "changes. add for 'monitor X', 'track X', 'follow X'; remove for 'stop "
                "monitoring X'; list for 'what are you monitoring'. Not for the screen, an app "
                "or a running task: those use sentry_monitor.",
    params={"action": S("add | remove | list"), "topic": S("The topic to add or remove.")},
    required=["action"],
)
def manage_monitor(args: dict, ctx: ToolContext) -> str:
    action = _action(args, {"add": ("track", "follow", "monitor"),
                            "remove": ("delete", "stop"), "list": ("status",)})
    watch = ctx.services.need("watch")
    if action == "add":
        return watch.add_topic(arg_str(args, "topic"))
    if action == "remove":
        return watch.remove_topic(arg_str(args, "topic"))
    topics = watch.topics()
    return f"Monitoring: {', '.join(topics)}." if topics else "No topics are being monitored."


_MONITOR = {
    "start": ("monitor", "watch"),
    "stop": ("cancel", "off", "halt"),
    "status": ("what_are_you_monitoring", "active", "describe"),
    "remove_target": ("stop_target", "delete_target"),
    "quieter": ("quiet", "cooldown_up"),
    "louder": ("loud", "cooldown_down"),
}


def _stop_watch(watch: object, target: str) -> str:
    gone = watch.stop_screen(target)
    if target:
        return f"Stopped watching for {target}." if gone else f"I am not watching for {target}."
    return (f"Stopped {gone} screen {'watch' if gone == 1 else 'watches'}." if gone
            else "No screen watch is running.")


@tool(
    name="sentry_monitor",
    description="Watches the screen for something and speaks up when it happens: 'monitor "
                "this', 'keep an eye on ...', 'tell me when the build finishes', 'what are you "
                "monitoring', 'stop monitoring', 'stop monitoring <target>', 'monitor quieter', "
                "'monitor louder'. Up to three watches at once. It looks at the screen only; "
                "it runs no commands.",
    params={
        "action": S("start | stop | status | remove_target | quieter | louder"),
        "target": S("What to look for on the screen, or the watch to stop."),
        "interval_seconds": N("Seconds between looks. Default 60, minimum 30."),
    },
    required=["action"],
)
def sentry_monitor(args: dict, ctx: ToolContext) -> str:
    action = _action(args, _MONITOR)
    watch = ctx.services.need("watch")
    target = arg_str(args, "target")
    if action == "start":
        return watch.watch_screen(target, arg_num(args, "interval_seconds", 60.0))
    if action == "stop":
        return _stop_watch(watch, target)
    if action == "remove_target":
        if not target:
            raise ToolError("Which watch should I stop?")
        return _stop_watch(watch, target)
    if action == "status":
        return watch.summary()
    return watch.pace(2.0 if action == "quieter" else 0.5)


@tool(
    name="screen_monitor",
    description="Start, stop or inspect a watch on the SCREEN (never the camera). start when "
                "the user wants to be told that an on-screen task has finished: an IDE agent, a "
                "download, a render, a test run. stop for 'stop monitoring', 'stop watching my "
                "screen', 'turn off sentry mode'.",
    params={
        "action": S("start | stop | status"),
        "goal": S("What visible condition should trigger a notification."),
        "interval_seconds": N("Seconds between looks. Default 60, minimum 30."),
    },
    required=["action"],
)
def screen_monitor(args: dict, ctx: ToolContext) -> str:
    action = _action(args, {"start": _MONITOR["start"], "stop": _MONITOR["stop"],
                            "status": _MONITOR["status"]})
    watch = ctx.services.need("watch")
    if action == "start":
        return watch.watch_screen(arg_str(args, "goal") or _DEFAULT_GOAL,
                                  arg_num(args, "interval_seconds", 60.0))
    return _stop_watch(watch, "") if action == "stop" else watch.summary()


_FOCUS = {
    "start": ("begin", "focus"),
    "lock_tab": ("lock_on_this_tab", "lock_this_tab", "this_is_the_tab", "stay_on_this_tab",
                 "keep_me_in_this_tab", "lock_current", "lock_surface"),
    "pause": ("freeze",),
    "resume": ("unpause",),
    "extend": ("add_time", "more_time"),
    "stop": ("abort", "cancel", "end"),
    "snooze": ("silence",),
    "excuse": ("research", "forgive"),
    "cadence": ("nag_interval", "interval"),
    "drill_sergeant": ("harsh", "be_harsh", "tough"),
    "gentle": ("standard", "normal", "polite"),
    "status": ("check", "remaining"),
}


@tool(
    name="sentry_focus",
    description="Focus sessions that nudge the user when they leave the app or tab they locked "
                "on: 'focus for 25', 'thirty minutes on this', 'lock on this tab', 'keep me in "
                "this tab', 'this is the tab', 'stay on this tab', 'pause focus', 'resume "
                "focus', 'give me ten more', 'snooze', 'excuse', 'be harsh today', 'stop focus'.",
    params={
        "action": S("start | lock_tab | pause | resume | extend | stop | snooze | excuse | "
                    "cadence | drill_sergeant | gentle | status"),
        "duration_minutes": I("Session length in minutes. Default 25."),
        "intent": S("What the session is for, if the user said."),
        "minutes": I("Minutes to add for extend. Default 10."),
        "seconds": I("Seconds for snooze (default 300) or for cadence, the gap between nudges."),
        "reason": S("Why this excursion is excused, e.g. 'research'."),
        "lock_app": B("True to lock on the frontmost application."),
        "lock_tab": B("True to lock on the current browser tab."),
    },
    required=["action"],
)
def sentry_focus(args: dict, ctx: ToolContext) -> str:
    action = _action(args, _FOCUS)
    focus = ctx.services.need("focus")
    if action == "start":
        return focus.begin(arg_int(args, "duration_minutes", 25), arg_str(args, "intent"),
                           lock_tab=arg_bool(args, "lock_tab"))
    if action == "lock_tab":
        return focus.lock(tab=True)
    if action == "extend":
        return focus.extend(arg_int(args, "minutes", 10))
    if action == "snooze":
        return focus.snooze(arg_num(args, "seconds", 0.0))
    if action == "excuse":
        return focus.excuse(arg_str(args, "reason"))
    if action == "cadence":
        return focus.set_nag(arg_num(args, "seconds", 0.0))
    if action in ("drill_sergeant", "gentle"):
        return focus.set_tone(action == "drill_sergeant")
    if action == "stop":
        return focus.end()
    return {"pause": focus.pause, "resume": focus.resume, "status": focus.describe}[action]()


@tool(
    name="focus_protocol",
    description="Plain focus or Pomodoro block, the same session sentry_focus controls: "
                "'start focus mode', 'start a 25-minute focus session', 'deep work mode', 'how "
                "much time is left in my focus session', 'end focus mode'.",
    params={
        "action": S("start | status | stop"),
        "duration_minutes": I("Length in minutes. Default 25."),
        "task": S("What the session is for, e.g. 'Writing API docs'."),
    },
    required=["action"],
    scheduling="WHEN_IDLE",
    declare_behavior=True,
)
def focus_protocol(args: dict, ctx: ToolContext) -> str:
    action = _action(args, {"start": ("begin",), "status": ("check", "remaining"),
                            "stop": ("end", "cancel")})
    focus = ctx.services.need("focus")
    if action == "start":
        return focus.begin(arg_int(args, "duration_minutes", 25), arg_str(args, "task"))
    return focus.end() if action == "stop" else focus.describe()
