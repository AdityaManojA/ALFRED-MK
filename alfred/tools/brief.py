"""Briefing tools: daily_brief, day_review, calendar_sync."""
from __future__ import annotations

import datetime as dt
from calendar import monthrange
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor, wait
from typing import Callable

from alfred import cache, net, store
from alfred.tools import B, I, S, ToolContext, ToolError, arg_bool, arg_int, arg_str, tool

BOUND_S = 6.0        # the whole briefing waits this long for its sections, then goes without
_STEP = {"month": 1, "quarter": 3, "year": 12}
_SKY = ((0, "clear"), (3, "partly cloudy"), (48, "foggy"), (57, "drizzling"), (67, "raining"),
        (77, "snowing"), (82, "showery"), (86, "snowing"), (99, "stormy"))
_ACTIONS = {"add": "add", "create": "add", "schedule": "add", "next": "next",
            "remove": "remove", "delete": "remove", "cancel": "remove"}


def _now() -> dt.datetime:
    return dt.datetime.now()


def _day(d: dt.date) -> str:
    return f"{d.strftime('%A')} {d.day} {d.strftime('%B')}"


# ---- what is due: important dates and regular payments ---------------------------
def _next_date(entry: dict, today: dt.date) -> dt.date:
    """The coming occurrence; a one-off keeps its own day. 29 February falls on the 28th."""
    first = dt.date.fromisoformat(entry["date"])
    if not entry.get("yearly"):
        return first
    for year in (today.year, today.year + 1):
        try:
            day = first.replace(year=year)
        except ValueError:
            day = dt.date(year, 2, 28)
        if day >= today:
            break
    return day


def _next_payment(first: dt.date, every: str, today: dt.date) -> dt.date:
    """The first payment day on or after today; the 31st falls on a shorter month's last day."""
    if first >= today:
        return first
    if every == "week":
        return today + dt.timedelta(days=(first - today).days % 7)
    step = _STEP[every]
    n = ((today.year - first.year) * 12 + today.month - first.month) // step * step
    while True:
        year, month = divmod(first.year * 12 + first.month - 1 + n, 12)
        day = dt.date(year, month + 1, min(first.day, monthrange(year, month + 1)[1]))
        if day >= today:
            return day
        n += step


def coming(days: int, today: dt.date) -> list[tuple[int, str]]:
    """[(days away, text)] for dates and payments within `days` days. Bad rows are skipped."""
    out: list[tuple[int, str]] = []
    for e in store.load("dates", []):
        try:
            day = _next_date(e, today)
            years = day.year - int(e["date"][:4])
            turns = f" ({years} years)" if e.get("yearly") and e.get("year_known") and years else ""
            out.append(((day - today).days, f"{e['title']}{turns}"))
        except (KeyError, TypeError, ValueError):
            continue
    for title, s in store.load("subscriptions", {}).items():
        try:
            day = _next_payment(dt.date.fromisoformat(s["first"]), s.get("every", "month"), today)
            cost = f"{float(s['amount']):,.2f} {s.get('currency', '')}".strip()
            out.append(((day - today).days, f"{title} {cost}"))
        except (KeyError, TypeError, ValueError):
            continue
    return sorted(row for row in out if 0 <= row[0] <= days)


def _events(day: dt.date) -> list[str]:
    return [f"{e.get('time', '')} {e.get('title', '')}".strip()
            for e in store.load("calendar", [])
            if isinstance(e, dict) and e.get("date") == day.isoformat()]


def _tasks(ctx: ToolContext, day: dt.date) -> list[str]:
    scheduler = ctx.services.scheduler
    out = []
    for t in scheduler.due_on(day) if scheduler else []:
        payload = t.get("payload")
        what = payload.get("message") if isinstance(payload, dict) else payload
        out.append(f"{str(t.get('trigger_time', ''))[11:16]} {what or t.get('name', '')}".strip())
    return out


# ---- daily_brief sections: each returns one sentence without its full stop, or '' ---
def _greeting(ctx: ToolContext, now: dt.datetime) -> str:
    part = ("Good morning" if 4 <= now.hour < 12 else "Good afternoon" if 12 <= now.hour < 17
            else "Good evening" if 17 <= now.hour < 22 else "Hello")
    name = str(ctx.config.get("user_name") or "").strip()
    return f"{part}{', ' + name if name else ''}. It is {_day(now.date())}"


def _city(args: dict, ctx: ToolContext) -> str:
    memory = ctx.services.memory
    return (arg_str(args, "city") or str(ctx.config.get("city") or "")
            or str(ctx.config.get("default_city") or "")
            or (memory and (memory.get("identity", "city") or memory.get("identity", "location")))
            or "").strip()


def _weather(city: str) -> str:
    k = cache.key("brief_weather", city=city.lower())
    if hit := cache.get(k):
        return str(hit)
    found = net.get_json("https://geocoding-api.open-meteo.com/v1/search",
                         params={"name": city, "count": 1}, timeout=4).get("results") or []
    if not found:
        return ""
    data = net.get_json("https://api.open-meteo.com/v1/forecast", timeout=4, params={
        "latitude": found[0]["latitude"], "longitude": found[0]["longitude"],
        "current": "temperature_2m,weather_code", "timezone": "auto", "forecast_days": 1,
        "daily": "temperature_2m_max,temperature_2m_min,precipitation_probability_max"})
    now, daily = data["current"], data["daily"]
    sky = next((word for code, word in _SKY if int(now["weather_code"]) <= code), "unsettled")
    text = (f"In {found[0].get('name', city)} it is {round(now['temperature_2m'])} degrees and "
            f"{sky}, with a high of {round(daily['temperature_2m_max'][0])} and a low of "
            f"{round(daily['temperature_2m_min'][0])}")
    rain = (daily.get("precipitation_probability_max") or [0])[0] or 0
    text += f" and a {round(rain)} percent chance of rain" if rain >= 40 else ""
    cache.put(k, text, 900)
    return text


def _mail(ctx: ToolContext) -> str:
    mail = ctx.services.mail
    if mail is None or not mail.configured():
        return ""
    total, items = mail.unread(3)
    if not total:
        return "There is no unread email"
    latest = "; ".join(f"{m.get('sender', 'someone')} about {m.get('subject') or 'no subject'}"
                       for m in items[:3])
    count = f"{total} unread email{'' if total == 1 else 's'}"
    return f"There {'is' if total == 1 else 'are'} {count}" + (f". Latest: {latest}" if latest
                                                                else "")


def _news(ctx: ToolContext) -> str:
    memory, search = ctx.services.memory, ctx.services.search
    topic = memory.get("preferences", "briefing_preference") if memory and search else ""
    items = search.news(topic, 1) if topic else []
    return f"In the news: {items[0]['title'].rstrip('.')}" if items else ""


def _system() -> str:
    import psutil
    text = (f"The computer is using {psutil.cpu_percent(interval=0.2):.0f} percent of its "
            f"processor and {psutil.virtual_memory().percent:.0f} percent of its memory")
    battery = psutil.sensors_battery()
    if battery:
        text += f", and the battery is at {battery.percent:.0f} percent"
    return text


def _listed(label: str, found: list[str]) -> str:
    return f"{label}: {'; '.join(found)}" if found else ""


def _gather(jobs: dict[str, Callable[[], str]], ctx: ToolContext) -> list[str]:
    """Run the sections side by side; one that fails or is late is left out."""
    pool = ThreadPoolExecutor(max_workers=6, thread_name_prefix="brief")
    futures = {name: pool.submit(fn) for name, fn in jobs.items()}
    wait(futures.values(), timeout=BOUND_S)
    pool.shutdown(wait=False, cancel_futures=True)
    out = []
    for name, f in futures.items():
        if not f.done() or f.cancelled():
            ctx.log.warning("briefing section %s was too slow", name)
        elif f.exception():
            ctx.log.warning("briefing section %s failed: %s", name, type(f.exception()).__name__)
        elif f.result():
            out.append(str(f.result()))
    return out


@tool(
    name="daily_brief",
    description="The morning or daily briefing in one go: greeting, weather, unread mail, "
                "today's reminders and calendar, dates due and the preferred news. Use for "
                "'good morning', 'daily brief', 'what does my day look like', 'status report'. "
                "Call it alone: it already covers weather, mail, reminders and news. Not for "
                "changing what the briefing contains.",
    params={
        "city": S("Optional city for the weather."),
        "include_email": B("Include unread mail. Default true."),
        "include_weather": B("Include the weather. Default true."),
        "include_reminders": B("Include today's reminders. Default true."),
        "include_system": B("Include processor, memory and battery. Default false."),
    },
    scheduling="WHEN_IDLE",
    declare_behavior=True,
    once_per_request=True,
)
def daily_brief(args: dict, ctx: ToolContext) -> str:
    now = _now()
    today = now.date()
    city = _city(args, ctx) if arg_bool(args, "include_weather", True) else ""

    def due() -> str:
        rows = coming(1, today)
        return ". ".join(f"{label}: {', '.join(texts)}" for label, texts in (
            ("Due today", [t for away, t in rows if away == 0]),
            ("Due tomorrow", [t for away, t in rows if away == 1])) if texts)

    jobs: dict[str, Callable[[], str]] = {}
    if city:
        jobs["weather"] = lambda: _weather(city)
    if arg_bool(args, "include_email", True):
        jobs["mail"] = lambda: _mail(ctx)
    if arg_bool(args, "include_reminders", True):
        jobs["reminders"] = lambda: _listed("Reminders today", _tasks(ctx, today))
    jobs["calendar"] = lambda: _listed("On the calendar today", _events(today))
    jobs["due"] = due
    jobs["news"] = lambda: _news(ctx)
    if arg_bool(args, "include_system", False):
        jobs["system"] = _system
    parts = [_greeting(ctx, now)] + _gather(jobs, ctx)
    ctx.show("Daily brief", "\n".join(f"{p}." for p in parts))
    return " ".join(f"{p}." for p in parts)


@tool(
    name="day_review",
    description="Reviews the user's day: tasks done and open, habits, spending, and what is "
                "planned tomorrow. Use for 'how was my day', 'wrap up my day', 'evening "
                "review'. The morning briefing is daily_brief.",
    params={},
    once_per_request=True,
)
def day_review(args: dict, ctx: ToolContext) -> str:
    today = _now().date()
    tomorrow = today + dt.timedelta(days=1)
    lines = []
    todo = [t for t in store.load("lists", {}).get("to-do", []) if isinstance(t, dict)]
    done = [str(t.get("text", "")) for t in todo if t.get("done")]
    still = [str(t.get("text", "")) for t in todo if not t.get("done")]
    if done:
        lines.append(f"Ticked off the to-do list: {', '.join(done)}")
    if still:
        more = f" and {len(still) - 8} more" if len(still) > 8 else ""
        lines.append(f"Still open: {', '.join(still[:8])}{more}")
    habits = store.load("habits", {})
    if habits:
        left = [h for h, days in habits.items() if today.isoformat() not in days]
        lines.append(f"Habits: {len(habits) - len(left)} of {len(habits)} done"
                     + (f"; not yet: {', '.join(left)}" if left else ""))
    spent: dict[str, float] = defaultdict(float)
    for e in store.load("expenses", []):
        if isinstance(e, dict) and e.get("date") == today.isoformat():
            spent[str(e.get("currency", ""))] += float(e.get("amount") or 0)
    if spent:
        lines.append("Spent today: "
                     + " and ".join(f"{v:,.2f} {c}".strip() for c, v in spent.items()))
    if had := _events(today):
        lines.append(f"Today's calendar: {'; '.join(had)}")
    ahead = sorted(_events(tomorrow) + [t for away, t in coming(1, today) if away == 1]
                   + _tasks(ctx, tomorrow))
    lines.append(f"Tomorrow: {'; '.join(ahead) if ahead else 'nothing planned'}")
    text = "\n".join(f"{ln}." for ln in lines)
    ctx.show("Your day", text)
    return text


def _when(e: dict) -> str:
    return f"{e.get('date', '')} {e.get('time', '')}"


@tool(
    name="calendar_sync",
    description="The local agenda of meetings and events: 'what's on my calendar', 'schedule "
                "a meeting', 'when is my next appointment', 'remove the dentist appointment'.",
    params={
        "action": S("list | add | next | remove"),
        "title": S("Title of the event."),
        "date": S("YYYY-MM-DD. Default today."),
        "time": S("HH:MM, 24-hour. Default 10:00."),
        "duration_minutes": I("Length in minutes. Default 30."),
    },
    required=["action"],
    scheduling="WHEN_IDLE",
    declare_behavior=True,
)
def calendar_sync(args: dict, ctx: ToolContext) -> str:
    action = _ACTIONS.get(arg_str(args, "action").lower(), "list")
    title, raw, now = arg_str(args, "title"), arg_str(args, "date").lower(), _now()
    try:
        day = (now.date() + dt.timedelta(days=raw == "tomorrow") if raw in ("", "today", "tomorrow")
               else dt.date.fromisoformat(raw))
        at = dt.datetime.strptime(arg_str(args, "time") or "10:00", "%H:%M").strftime("%H:%M")
    except ValueError:
        raise ToolError("Give the date as year-month-day and the time as hours:minutes.") from None

    if action == "add":
        if not title:
            raise ToolError("What should the event be called?")
        minutes = max(1, arg_int(args, "duration_minutes", 30))

        def add(events: list) -> None:
            stamp = f"evt_{now.strftime('%Y%m%d%H%M%S')}"
            # two events added in the same second must not share an id
            taken = any(isinstance(e, dict) and e.get("id") == stamp for e in events)
            events.append({"id": f"{stamp}_{len(events)}" if taken else stamp, "title": title,
                           "date": day.isoformat(), "time": at, "duration": minutes,
                           "created_at": now.isoformat(timespec="seconds")})
            events.sort(key=_when)
        store.change("calendar", [], add, f"add '{title}' to the calendar")
        return f"Added '{title}' on {_day(day)} at {at}."

    events = [e for e in store.load("calendar", []) if isinstance(e, dict)]
    if action == "next":
        nxt = next((e for e in sorted(events, key=_when)
                    if _when(e) >= now.strftime("%Y-%m-%d %H:%M")), None)
        if nxt is None:
            return "Nothing is coming up on the calendar."
        on = _day(dt.date.fromisoformat(nxt["date"]))
        return f"Next is '{nxt.get('title', '')}' on {on} at {nxt.get('time', '')}."

    if action == "remove":
        if not title:
            raise ToolError("Which event should I remove?")
        hits = [e for e in events if title.lower() in str(e.get("title", "")).lower()
                and (not raw or e.get("date") == day.isoformat())]
        if not hits:
            return f"There is no event matching '{title}'."
        if len(hits) > 1 and not raw:
            days = ", ".join(sorted({str(e.get("date")) for e in hits}))
            return f"{len(hits)} events match '{title}', on {days}. Which date?"
        names = ", ".join(f"'{e.get('title', '')}'" for e in hits)
        store.change("calendar", [], lambda data: data.__setitem__(
            slice(None), [e for e in data if e not in hits]), f"remove '{title}' from the calendar")
        return f"Removed {names} from the calendar."

    todays = sorted((e for e in events if e.get("date") == day.isoformat()), key=_when)
    if not todays:
        return f"Nothing is on the calendar for {_day(day)}."
    text = "; ".join(f"{e.get('time', '')} {e.get('title', '')} ({e.get('duration', 30)} minutes)"
                     for e in todays)
    ctx.show(f"Calendar: {_day(day)}", text.replace("; ", "\n"))
    return f"{len(todays)} event{'' if len(todays) == 1 else 's'} on {_day(day)}: {text}."
