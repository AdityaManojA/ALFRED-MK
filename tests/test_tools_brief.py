from __future__ import annotations

import datetime as dt
import sys
import threading
import types

import pytest

import alfred.tools.brief as brief
from alfred import store
from alfred.bus import ShowContent
from alfred.tools import registry

NOW = dt.datetime(2026, 12, 26, 8, 30)          # a Saturday
TODAY, TOMORROW = "2026-12-26", "2026-12-27"
GEO = {"results": [{"name": "Pune", "latitude": 18.52, "longitude": 73.86}]}
FORECAST = {"current": {"temperature_2m": 24.4, "weather_code": 2},
            "daily": {"temperature_2m_max": [29.6], "temperature_2m_min": [14.2],
                      "precipitation_probability_max": [60]}}


class FakeMail:
    def __init__(self, total: int = 412, ok: bool = True) -> None:
        self.total, self.ok, self.asked = total, ok, []

    def configured(self) -> bool:
        return self.ok

    def unread(self, max_count: int = 5) -> tuple[int, list[dict]]:
        self.asked.append(max_count)
        rows = [{"sender": n, "subject": s, "snippet": ""} for n, s in
                (("Asha", "Budget"), ("Ravi", "Lunch"), ("Bank", "Statement"), ("Zed", "Spam"))]
        return self.total, rows[:min(max_count, self.total)]


class FakeScheduler:
    def due_on(self, day: dt.date) -> list[dict]:
        if day.isoformat() == TODAY:
            return [{"name": "meds", "trigger_time": f"{TODAY}T09:00:00", "status": "pending",
                     "payload": {"message": "take the tablets"}}]
        return [{"name": "call the bank", "trigger_time": f"{TOMORROW}T11:15:00",
                 "status": "pending", "payload": ""}]


class FakeMemory:
    def __init__(self, **values: str) -> None:
        self.values = values

    def get(self, category: str, key: str) -> str | None:
        return self.values.get(key)


class FakeSearch:
    def news(self, query: str, max_results: int = 5) -> list[dict]:
        return [{"title": f"Big step for {query}.", "url": "", "source": "Wire",
                 "snippet": "", "date": ""}]


@pytest.fixture(autouse=True)
def _frozen(monkeypatch, fake_store):
    monkeypatch.setattr(brief, "_now", lambda: NOW)


def _fill_stores() -> None:
    store.change("dates", [], lambda d: d.extend([
        {"title": "Mum's birthday", "date": "1960-12-26", "yearly": True, "year_known": True},
        {"title": "Passport renewal", "date": TOMORROW, "yearly": False, "year_known": True},
        {"title": "Far away", "date": "2027-06-01", "yearly": False, "year_known": True},
        {"title": "broken"}]))
    store.change("subscriptions", {}, lambda d: d.update(
        netflix={"amount": 649, "every": "month", "first": "2026-01-27", "currency": "INR"},
        gym={"amount": 50, "every": "week", "first": "2026-12-01", "currency": ""}))
    store.change("calendar", [], lambda d: d.extend([
        {"id": "evt_1", "title": "Standup", "date": TODAY, "time": "10:00", "duration": 15},
        {"id": "evt_2", "title": "Dentist", "date": TOMORROW, "time": "16:00", "duration": 30}]))


def test_schemas_match_legacy(assert_matches_legacy):
    for name in ("daily_brief", "day_review", "calendar_sync"):
        assert_matches_legacy(name)
        assert len(registry.get(name).description) <= 400
    assert registry.get("daily_brief").once_per_request
    assert registry.get("day_review").once_per_request


def test_daily_brief_with_nothing_available_is_still_a_greeting(call_tool, services, fake_http):
    services.llm = services.session = None
    assert call_tool("daily_brief") == "Good morning. It is Saturday 26 December."
    assert fake_http.calls == []


@pytest.mark.parametrize("hour,word", [(3, "Hello"), (4, "Good morning"), (12, "Good afternoon"),
                                       (17, "Good evening"), (22, "Hello")])
def test_greeting_by_hour_with_name(call_tool, ctx, monkeypatch, hour, word):
    ctx.config.set("user_name", "Aditya")
    monkeypatch.setattr(brief, "_now", lambda: NOW.replace(hour=hour))
    assert call_tool("daily_brief").startswith(f"{word}, Aditya. It is Saturday 26 December.")


def test_daily_brief_includes_every_section(call_tool, services, fake_http, fake_bus):
    _fill_stores()
    fake_http.on("geocoding-api.open-meteo.com", json=GEO)
    fake_http.on("api.open-meteo.com/v1/forecast", json=FORECAST)
    services.mail, services.scheduler = FakeMail(), FakeScheduler()
    services.memory, services.search = FakeMemory(briefing_preference="space"), FakeSearch()
    out = call_tool("daily_brief", city="Pune")
    assert out == (
        "Good morning. It is Saturday 26 December. "
        "In Pune it is 24 degrees and partly cloudy, with a high of 30 and a low of 14 and a "
        "60 percent chance of rain. "
        "There are 412 unread emails. Latest: Asha about Budget; Ravi about Lunch; Bank about "
        "Statement. "
        "Reminders today: 09:00 take the tablets. "
        "On the calendar today: 10:00 Standup. "
        "Due today: Mum's birthday (66 years). Due tomorrow: Passport renewal, netflix 649.00 "
        "INR. "
        "In the news: Big step for space.")
    assert services.mail.asked == [3]
    assert fake_bus.last(ShowContent).title == "Daily brief"
    low = out.lower()
    assert not any(bad in low for bad in ("delivered", "do not", "you must", "call ", "sir",
                                          "tell the user", "system"))
    call_tool("daily_brief", city="pune")
    assert len(fake_http.calls) == 2                # the weather came from the cache


def test_daily_brief_flags_and_city_sources(call_tool, ctx, services, fake_http):
    fake_http.on("geocoding-api.open-meteo.com", json=GEO)
    fake_http.on("api.open-meteo.com/v1/forecast", json=FORECAST)
    services.mail, services.scheduler = FakeMail(1), FakeScheduler()
    services.memory = FakeMemory(city="Pune")
    out = call_tool("daily_brief")
    assert "In Pune" in out and "There is 1 unread email. Latest: Asha about Budget." in out
    assert fake_http.calls[0][2]["params"]["name"] == "Pune"
    out = call_tool("daily_brief", include_email=False, include_weather=False,
                    include_reminders=False)
    assert out == "Good morning. It is Saturday 26 December."
    services.mail = FakeMail(0)
    assert "There is no unread email." in call_tool("daily_brief", include_weather=False)
    services.mail = FakeMail(ok=False)
    assert "email" not in call_tool("daily_brief", include_weather=False)


def test_daily_brief_system_only_when_asked(call_tool, monkeypatch):
    fake = types.SimpleNamespace(
        cpu_percent=lambda interval=None: 12.4,
        virtual_memory=lambda: types.SimpleNamespace(percent=61.0),
        sensors_battery=lambda: types.SimpleNamespace(percent=80.0, power_plugged=True))
    monkeypatch.setitem(sys.modules, "psutil", fake)
    assert "processor" not in call_tool("daily_brief")
    assert call_tool("daily_brief", include_system=True).endswith(
        "The computer is using 12 percent of its processor and 61 percent of its memory, and "
        "the battery is at 80 percent.")


def test_daily_brief_drops_failed_and_slow_sections(call_tool, services, fake_http, monkeypatch):
    fake_http.on("geocoding-api.open-meteo.com", error=ConnectionError())
    release = threading.Event()

    class SlowMail(FakeMail):
        def unread(self, max_count: int = 5) -> tuple[int, list[dict]]:
            release.wait(5)
            return 7, []

    services.mail, services.scheduler = SlowMail(), FakeScheduler()
    monkeypatch.setattr(brief, "BOUND_S", 0.03)
    try:
        out = call_tool("daily_brief", city="Pune")
    finally:
        release.set()
    assert out == ("Good morning. It is Saturday 26 December. "
                   "Reminders today: 09:00 take the tablets.")


def test_day_review_from_store_fixtures(call_tool, services, fake_bus):
    _fill_stores()
    store.change("lists", {}, lambda d: d.update({"to-do": [
        {"text": "post the letter", "done": True}, *(
            {"text": f"task {n}", "done": False} for n in range(1, 11))]}))
    store.change("habits", {}, lambda d: d.update(run=[TODAY], read=["2026-12-25"]))
    store.change("expenses", [], lambda d: d.extend([
        {"date": TODAY, "amount": 120.5, "category": "food", "note": "", "currency": "INR"},
        {"date": TODAY, "amount": 30, "category": "cab", "note": "", "currency": "INR"},
        {"date": "2026-12-25", "amount": 999, "category": "x", "note": "", "currency": "INR"}]))
    services.scheduler = FakeScheduler()
    out = call_tool("day_review")
    assert out.split("\n") == [
        "Ticked off the to-do list: post the letter.",
        "Still open: task 1, task 2, task 3, task 4, task 5, task 6, task 7, task 8 and 2 more.",
        "Habits: 1 of 2 done; not yet: read.",
        "Spent today: 150.50 INR.",
        "Today's calendar: 10:00 Standup.",
        "Tomorrow: 11:15 call the bank; 16:00 Dentist; Passport renewal; netflix 649.00 INR.",
    ]
    shown = fake_bus.last(ShowContent)
    assert shown.title == "Your day" and shown.text == out


def test_day_review_with_nothing(call_tool, services):
    assert call_tool("day_review") == "Tomorrow: nothing planned."


def test_coming_handles_payment_cycles():
    store.change("subscriptions", {}, lambda d: d.update(
        rent={"amount": 100, "every": "month", "first": "2026-01-31", "currency": "AED"},
        tax={"amount": 5, "every": "year", "first": "2020-12-26", "currency": ""},
        bad={"amount": "x"}))
    assert brief.coming(1, dt.date(2026, 12, 26)) == [(0, "tax 5.00")]
    assert brief.coming(0, dt.date(2027, 2, 28)) == [(0, "rent 100.00 AED")]


def test_calendar_round_trip(call_tool, tmp_paths, fake_store, fake_bus):
    assert call_tool("calendar_sync", action="list") == \
        "Nothing is on the calendar for Saturday 26 December."
    assert call_tool("calendar_sync", action="next") == "Nothing is coming up on the calendar."
    assert call_tool("calendar_sync", action="add", title="Design sync", time="14:30",
                     duration_minutes=45) == "Added 'Design sync' on Saturday 26 December at 14:30."
    assert call_tool("calendar_sync", action="add", title="Dentist", date=TOMORROW) == \
        "Added 'Dentist' on Sunday 27 December at 10:00."
    saved = fake_store.files[tmp_paths / "home" / "calendar.json"]
    assert [e["title"] for e in saved] == ["Design sync", "Dentist"]
    assert saved[0] == {"id": "evt_20261226083000", "title": "Design sync", "date": TODAY,
                        "time": "14:30", "duration": 45, "created_at": "2026-12-26T08:30:00"}
    assert saved[1]["id"] == "evt_20261226083000_1"      # same second, different id
    assert call_tool("calendar_sync", action="list") == \
        "1 event on Saturday 26 December: 14:30 Design sync (45 minutes)."
    assert fake_bus.last(ShowContent).text == "14:30 Design sync (45 minutes)"
    assert call_tool("calendar_sync", action="next") == \
        "Next is 'Design sync' on Saturday 26 December at 14:30."
    assert call_tool("calendar_sync", action="remove", title="design") == \
        "Removed 'Design sync' from the calendar."
    assert call_tool("calendar_sync", action="next") == \
        "Next is 'Dentist' on Sunday 27 December at 10:00."
    assert store.undo() == "Undone: remove 'design' from the calendar"
    assert len(store.load("calendar", [])) == 2


def test_calendar_refusals(call_tool):
    assert call_tool("calendar_sync", action="add") == "What should the event be called?"
    assert call_tool("calendar_sync", action="remove") == "Which event should I remove?"
    assert call_tool("calendar_sync", action="remove", title="x") == \
        "There is no event matching 'x'."
    assert "year-month-day" in call_tool("calendar_sync", action="add", title="x", date="soon")
    assert "hours:minutes" in call_tool("calendar_sync", action="add", title="x", time="4pm")
    call_tool("calendar_sync", action="add", title="Review", date=TODAY)
    call_tool("calendar_sync", action="add", title="Review", date=TOMORROW)
    assert call_tool("calendar_sync", action="remove", title="review") == \
        "2 events match 'review', on 2026-12-26, 2026-12-27. Which date?"
    assert call_tool("calendar_sync", action="remove", title="review", date=TOMORROW) == \
        "Removed 'Review' from the calendar."
    assert [e["date"] for e in store.load("calendar", [])] == [TODAY]
    assert call_tool("calendar_sync") == "Missing: action."
