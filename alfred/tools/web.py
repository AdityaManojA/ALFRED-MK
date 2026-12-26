"""Web tools: web_search, news_brief, flight_finder."""
from __future__ import annotations

import datetime as dt
import re
from urllib.parse import quote_plus

from alfred.tools import A, B, I, S, ToolContext, ToolError, arg_int, arg_str, tool

_PREFIX = {
    "research": "Comprehensive, detailed explanation of: {q}. Include background, key facts "
                "and the current state.",
    "price": "Current price of {q}: how much does it cost today?",
}
_DATE_FORMATS = ("%Y-%m-%d", "%d/%m/%Y", "%d.%m.%Y", "%d-%m-%Y", "%d %B %Y", "%B %d %Y",
                 "%d %b %Y", "%b %d %Y")
_YEARLESS = ("%d %B", "%B %d", "%d %b", "%b %d", "%d/%m")
_CABINS = ("economy", "premium", "business", "first")


def _today() -> dt.date:
    return dt.date.today()


def _spoken(text: str, limit: int = 1200) -> str:
    """The text cut at a sentence end: the full answer is on screen."""
    if len(text) <= limit:
        return text
    cut = text[:limit]
    end = max(cut.rfind(". "), cut.rfind("\n"))
    return cut[:end + 1].strip() if end > limit // 2 else cut.strip()


@tool(
    name="web_search",
    description="Searches the web. Use for any question about current facts, events, prices "
                "or topics instead of guessing. Modes: search (default), news (latest "
                "headlines on a topic), research (a thorough answer), price (what something "
                "costs), compare (items side by side).",
    params={
        "query": S("Search query or topic."),
        "mode": S("search | news | research | price | compare"),
        "items": A("Items to compare (compare mode)."),
        "aspect": S("What to compare: price | specs | reviews | features"),
    },
    required=["query"],
    blocking=False,
)
def web_search(args: dict, ctx: ToolContext) -> str:
    query = arg_str(args, "query")
    raw = args.get("items") or []
    items = [str(i).strip() for i in (raw.split(",") if isinstance(raw, str) else raw)
             if str(i).strip()]
    mode = "compare" if items else arg_str(args, "mode", "search").lower()
    if mode == "compare":
        aspect = arg_str(args, "aspect") or "features, price and reviews"
        asked = f"Compare {', '.join(items) or query} in terms of {aspect}. Give specific facts."
    else:
        asked = _PREFIX.get(mode, "{q}").format(q=query)
    search = ctx.services.need("search")
    text = search.web(asked, mode="news" if mode == "news" else "search")
    if not text:
        return f"I found nothing on the web for {query}."
    ctx.show(f"Search: {query}", text)
    return _spoken(text)


@tool(
    name="news_brief",
    description="Current news headlines, optionally on one topic: 'what's in the news', "
                "'latest headlines on AI', 'any news about India'.",
    params={
        "topic": S("Optional topic such as 'technology', 'India', 'sports'. Leave out for "
                   "world headlines."),
        "count": I("How many headlines, 1 to 10. Default 5."),
    },
    once_per_request=True,
)
def news_brief(args: dict, ctx: ToolContext) -> str:
    topic = arg_str(args, "topic")
    count = max(1, min(arg_int(args, "count", 5), 10))
    items = ctx.services.need("search").news(topic or "top world news today", count)[:count]
    if not items:
        return "I could not get any headlines right now."
    head = f"Headlines on {topic}" if topic else "Headlines"
    ctx.show(head, "\n\n".join(
        "\n".join(x for x in (i.get("title", ""), i.get("snippet", ""), i.get("url", "")) if x)
        for i in items))
    return f"{head}: " + " ".join(
        f"{n}. {str(i.get('title', '')).rstrip('.')}"
        + (f" ({i['source']})." if i.get("source") else ".") for n, i in enumerate(items, 1))


def parse_date(text: str, today: dt.date) -> dt.date:
    """A calendar day from what the model sent. A day without a year is its next occurrence."""
    raw = re.sub(r"(?<=\d)(st|nd|rd|th)\b", "", text.strip().lower()).replace(",", " ")
    raw = " ".join(raw.split())
    if raw in ("today", "tomorrow"):
        return today + dt.timedelta(days=raw == "tomorrow")
    for fmt in _DATE_FORMATS:
        try:
            return dt.datetime.strptime(raw, fmt).date()
        except ValueError:
            pass
    for fmt in _YEARLESS:
        try:  # 2000 is a leap year, so 29 February parses
            day = dt.datetime.strptime(f"{raw} 2000", f"{fmt} %Y").date()
        except ValueError:
            continue
        for year in (today.year, today.year + 1):
            try:
                found = day.replace(year=year)
            except ValueError:
                continue
            if found >= today:
                return found
    raise ToolError(f"I did not understand the date '{text}'. Give it as year-month-day.")


def flights_url(origin: str, destination: str, day: dt.date, back: dt.date | None = None,
                passengers: int = 1, cabin: str = "") -> str:
    """Google Flights reads the trip from a plain sentence in q=."""
    q = f"Flights from {origin} to {destination} on {day.isoformat()}"
    if back:
        q += f" returning {back.isoformat()}"
    else:
        q += " one way"
    if passengers > 1:
        q += f" for {passengers} adults"
    if cabin and cabin != "economy":
        q += f" {cabin} class"
    return "https://www.google.com/travel/flights?q=" + quote_plus(q)


@tool(
    name="flight_finder",
    description="Opens a Google Flights search for a trip and gives a short summary of the "
                "options: 'find flights from Dubai to London on 14 March'.",
    params={
        "origin": S("Departure city or airport code."),
        "destination": S("Arrival city or airport code."),
        "date": S("Departure date, YYYY-MM-DD."),
        "return_date": S("Return date for a round trip, YYYY-MM-DD."),
        "passengers": I("Number of adults. Default 1."),
        "cabin": S("economy | premium | business | first"),
        "save": B("Not used: the results stay in the browser."),
    },
    required=["origin", "destination", "date"],
    blocking=False,
)
def flight_finder(args: dict, ctx: ToolContext) -> str:
    origin, destination = arg_str(args, "origin"), arg_str(args, "destination")
    today = _today()
    day = parse_date(arg_str(args, "date"), today)
    back = parse_date(arg_str(args, "return_date"), today) if arg_str(args, "return_date") else None
    if day < today:
        raise ToolError(f"{day.isoformat()} is in the past.")
    if back and back < day:
        raise ToolError("The return date is before the departure date.")
    passengers = max(1, min(arg_int(args, "passengers", 1), 9))
    cabin = next((c for c in _CABINS if c in arg_str(args, "cabin").lower()), "")
    ctx.platform.open_url(flights_url(origin, destination, day, back, passengers, cabin))
    trip = f"{origin} to {destination} on {day.strftime('%A %d %B %Y')}"
    trip += f", returning {back.strftime('%A %d %B %Y')}" if back else ""
    llm = ctx.services.llm
    summary = llm.search(
        f"Flights from {origin} to {destination} on {day.isoformat()}"
        + (f", returning {back.isoformat()}" if back else "")
        + (f", {cabin} class" if cabin else "")
        + ". In two sentences: which airlines fly it, how long it takes and the typical "
          "lowest fare.") if llm else ""
    return f"Google Flights is open for {trip}. {_spoken(summary.strip(), 500)}".strip()
