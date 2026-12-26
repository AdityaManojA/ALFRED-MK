"""Memory tools: save and recall facts about the user, daily-briefing preferences."""
from __future__ import annotations

from alfred import cache
from alfred.tools import A, S, ToolContext, ToolError, ToolResult, arg_str, tool


@tool(
    name="save_memory",
    description="Saves a lasting personal fact about the user: name, city, job, "
                "preferences, people, projects, plans. Call it silently when the user "
                "reveals one; never announce it. Not for weather, reminders, searches, "
                "one-off commands or dates (important_dates). Values in English.",
    params={
        "category": S("identity | preferences | projects | relationships | wishes | notes"),
        "key": S("Short snake_case name, e.g. favorite_food."),
        "value": S("The fact, in English."),
    },
    required=["category", "key", "value"],
)
def save_memory(args: dict, ctx: ToolContext) -> ToolResult:
    text = ctx.services.need("memory").save(
        arg_str(args, "category"), arg_str(args, "key"), arg_str(args, "value"))
    return ToolResult(text, silent=True)


@tool(
    name="recall_memory",
    description="Looks up stored facts about the user that are not shown in your memory "
                "block, such as the names under [ALSO REMEMBERED]. Call it before saying "
                "you do not know something personal, and when asked what you remember "
                "(leave query empty for everything). Local and instant.",
    params={"query": S("A keyword or two. Empty lists everything.")},
)
def recall_memory(args: dict, ctx: ToolContext) -> str:
    query = arg_str(args, "query")
    rows = ctx.services.need("memory").search(query, limit=1000)
    if not rows:
        return f"Nothing is stored about '{query}'." if query else "Nothing is stored yet."
    head = f"Stored facts matching '{query}':" if query else "Stored facts:"
    shown = rows[:8 if query else 30]       # "everything" still has to fit one reply
    more = len(rows) - len(shown)
    return "\n".join([head, *(f"{cat}/{key.replace('_', ' ')}: {value}"
                              for cat, key, value in shown),
                      *([f"(+{more} more; search with a narrower keyword)"] if more else [])])


@tool(
    name="update_daily_briefing",
    description="Saves what the user wants in the daily briefing: topics, news "
                "categories, or the city for its weather. If they only say 'update my "
                "briefing' with no details, ask what to change first, then call this.",
    params={
        "preferences": S("What the briefing should focus on, in English, e.g. 'tech "
                         "news, AI and cricket'."),
        "city": S("City for the briefing's weather, if the user named one."),
        "topics": A("Specific topics, if listed."),
    },
    required=["preferences"],
    scheduling="WHEN_IDLE",
    declare_behavior=True,
)
def update_daily_briefing(args: dict, ctx: ToolContext) -> str:
    memory = ctx.services.need("memory")
    prefs, city = arg_str(args, "preferences"), arg_str(args, "city")
    raw = args.get("topics") or []
    topics = [str(t).strip() for t in (raw.split(",") if isinstance(raw, str) else raw)
              if str(t).strip()]
    if topics:
        prefs = f"{prefs} (Topics: {', '.join(topics)})"
    if not prefs:
        raise ToolError("What should the briefing focus on?")
    memory.save("preferences", "briefing_preference", prefs)
    if city:
        memory.save("identity", "city", city)
    for prefix in ("weather:", "daily_brief:", "web_news:"):   # stale answers used the old ones
        cache.invalidate(prefix)
    return f"Briefing focus saved: {prefs}." + (f" Weather location: {city}." if city else "")
