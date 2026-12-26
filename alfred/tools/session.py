"""Session tools: sleep, quit, clear the chat, undo, and a slow job in the background."""
from __future__ import annotations

from alfred import store
from alfred.tools import B, S, ToolContext, ToolError, ToolResult, arg_bool, arg_str, choice, tool


@tool(
    name="go_to_sleep",
    description="Puts the assistant into standby: 'go to sleep', 'sleep', 'take a nap', "
                "'stand down', 'stop listening', 'sleep mode'. It stops listening until "
                "the wake word. This does not quit the application.",
    once_per_request=True,
)
def go_to_sleep(args: dict, ctx: ToolContext) -> ToolResult:
    return ToolResult("Going to sleep. The wake word wakes me.", then="sleep")


@tool(
    name="shutdown_alfred",
    description="Quits the assistant application. Only on a direct, explicit order to "
                "shut down, quit or exit the assistant. Never on a casual goodbye, "
                "background speech, a film or song lyrics, and never for a request to "
                "sleep (go_to_sleep). Needs confirmation=true.",
    params={"confirmation": B("True only when the user explicitly ordered the shutdown.")},
    required=["confirmation"],
    once_per_request=True,
)
def shutdown_alfred(args: dict, ctx: ToolContext) -> "str | ToolResult":
    if not arg_bool(args, "confirmation"):
        return "Shutdown ignored: it needs an explicit order to quit."
    return ToolResult("Shutting down.", then="shutdown")


@tool(
    name="clear_chat",
    description="Clears the conversation and the chat log and starts a fresh session: "
                "'clear the chat', 'wipe the history', 'start over'.",
    once_per_request=True,
)
def clear_chat(args: dict, ctx: ToolContext) -> ToolResult:
    return ToolResult("Chat cleared.", then="clear_chat")


@tool(
    name="undo",
    description="Reverses the last change you made: a list, note, budget or other saved "
                "entry, a file you moved or wrote, a setting you changed. Use on 'undo', "
                "'revert', 'take it back', 'put it back', 'cancel that'. action='list' "
                "says what can be undone. Not the undo key of the app on screen.",
    params={"action": S("undo | list. Default undo.")},
)
def undo(args: dict, ctx: ToolContext) -> str:
    if choice(args, "action", ("undo", "list"), "undo") == "list":
        labels = store.undo_labels()[::-1]
        return "Can be undone, newest first: " + "; ".join(labels) + "." if labels \
            else "Nothing to undo."
    return store.undo()


# Answers "Still working" after timeout_s and reports through the late-result path,
# so the voice turn never waits for the model call below.
@tool(
    name="queue_background_task",
    description="Hands a slow thinking or research job to a background worker while "
                "the conversation goes on: 'look into X and tell me when you are done', "
                "a long comparison, a draft, a summary. The answer is announced when "
                "ready. Not for anything another tool does.",
    params={
        "task_type": S("What kind of job, e.g. research, summary, draft, comparison."),
        "payload": S("The full task in English, with every detail the worker needs."),
    },
    required=["task_type"],
    timeout_s=2.0,
)
def queue_background_task(args: dict, ctx: ToolContext) -> str:
    llm = ctx.services.need("llm")
    kind, payload = arg_str(args, "task_type"), arg_str(args, "payload")
    task = f"{kind}: {payload}" if payload else kind
    out = ""
    if any(w in kind.lower() for w in ("web", "search", "research", "news")):
        out = llm.search(task, timeout_s=60.0)
    out = out or llm.text(
        f"Do this task and answer in plain spoken sentences, at most 80 words, no "
        f"markdown, no preamble.\n\nTask: {task}", tier="smart", timeout_s=60.0)
    if not out.strip():
        raise ToolError(f"The {kind} task produced no result.")
    return out.strip()
