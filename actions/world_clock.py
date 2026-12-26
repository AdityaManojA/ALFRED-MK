"""The time in other places, and one moment shown in several time zones."""
from __future__ import annotations

from datetime import datetime
from zoneinfo import ZoneInfo


def _zone(name: str):
    try:
        return ZoneInfo(name.strip().replace(" ", "_"))
    except Exception:
        raise ValueError(f"'{name}' is not a time zone name such as Asia/Dubai") from None


def world_clock(parameters: dict) -> str:
    p = parameters or {}
    zones = p.get("zones") or []
    if isinstance(zones, str):
        zones = [zones]
    if not zones:
        return "Which place?"
    try:
        home = _zone(p["from_zone"]) if p.get("from_zone") else None
        moment = datetime.now(home) if home else datetime.now().astimezone()
        if p.get("time"):
            day = datetime.strptime(p["date"], "%Y-%m-%d") if p.get("date") else moment
            clock = datetime.strptime(str(p["time"]).strip(), "%H:%M")
            moment = datetime(day.year, day.month, day.day, clock.hour, clock.minute, tzinfo=home)
            if home is None:
                moment = moment.astimezone()
        lines = [f"{moment:%H:%M %A} {'in ' + p['from_zone'] if home else 'here'} is:" if p.get("time") else "Now:"]
        for z in zones:
            there = moment.astimezone(_zone(str(z)))
            hours = (there.utcoffset() - moment.utcoffset()).total_seconds() / 3600
            gap = f"{abs(hours):g} hours {'ahead' if hours > 0 else 'behind'}" if hours else "same time"
            lines.append(f"{str(z).split('/')[-1].replace('_', ' ')}: {there:%H:%M, %A %d %B} ({gap})")
        return "\n".join(lines)
    except ValueError as e:
        return f"I could not work out that time: {e}."


TOOL = {
    "name": "world_clock",
    "description": (
        "The current time in other places, or what one time means elsewhere ('what is 6 pm here in London', "
        "'a time that suits Dubai and New York')."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "zones": {"type": "ARRAY", "items": {"type": "STRING"},
                  "description": "IANA zones you derive from the places named, e.g. ['Asia/Dubai', 'America/New_York']."},
        "time": {"type": "STRING", "description": "HH:MM, 24-hour, to convert. Leave out for now."},
        "date": {"type": "STRING", "description": "YYYY-MM-DD for that time. Default today."},
        "from_zone": {"type": "STRING", "description": "IANA zone the time is in. Default: this computer's."},
    }, "required": ["zones"]},
    "handler": world_clock,
}
