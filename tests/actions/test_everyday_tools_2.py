"""Dates, payments, loans, budgets, goals, health, journal, snippets, flashcards, chance, passwords,
QR codes, driving distance, air quality and disk space."""
from datetime import date, timedelta
from unittest.mock import MagicMock

import pytest

from actions import (air_quality, budgets, day_review, expenses, flashcards, goals, health_log, important_dates,
                     journal, loans, make_password, qr_code, random_pick, snippets, storage_report,
                     subscriptions, travel_time)
from actions.clipboard_manager import is_sensitive_content
from core import store, undo

TODAY = date.today()


@pytest.fixture(autouse=True)
def _own_store(tmp_path, monkeypatch):
    monkeypatch.setattr(store, "DIR", tmp_path / "alfred")
    monkeypatch.setattr(undo, "_stack", [])


def test_birthday_without_a_year_and_reminder_the_day_before():
    tomorrow = TODAY + timedelta(days=1)
    assert "tomorrow" in important_dates.important_dates({"action": "add", "title": "Mum's birthday", "date": f"{tomorrow:%m-%d}"})
    assert important_dates.coming(1) == [(1, "Mum's birthday")]
    assert day_review.due_soon() == "Tomorrow: Mum's birthday."
    assert "Mum's birthday" in day_review.day_review({})
    assert "Removed" in important_dates.important_dates({"action": "remove", "title": "mum's birthday"})


def test_next_occurrence_and_counting():
    leap = {"date": "2000-02-29", "yearly": True}
    assert important_dates._next(leap, date(2027, 1, 1)) == date(2027, 2, 28)
    assert important_dates._next(leap, date(2027, 3, 1)) == date(2028, 2, 29)
    assert important_dates._next({"date": "2020-01-01", "yearly": False}, TODAY) == date(2020, 1, 1)
    count = important_dates.important_dates
    assert count({"action": "count", "date": "2027-01-01", "other_date": "2027-01-31"}).startswith("30 days")
    assert "31 January 2027" in count({"action": "count", "date": "2027-01-01", "days": 30})
    assert "YYYY" in count({"action": "add", "title": "x", "date": "soon"})


@pytest.mark.parametrize("first, every, today, due", [
    ("2026-01-31", "month", "2026-02-10", "2026-02-28"),
    ("2026-01-31", "month", "2026-03-01", "2026-03-31"),
    ("2026-01-05", "month", "2026-01-05", "2026-01-05"),
    ("2026-01-05", "quarter", "2026-01-06", "2026-04-05"),
    ("2024-02-29", "year", "2026-03-01", "2027-02-28"),
    ("2026-01-01", "week", "2026-01-09", "2026-01-15"),
    ("2026-05-05", "week", "2026-01-09", "2026-05-05"),
])
def test_next_payment(first, every, today, due):
    assert subscriptions.next_due(date.fromisoformat(first), every, date.fromisoformat(today)) == date.fromisoformat(due)


def test_subscriptions_total():
    add = {"action": "add", "currency": "inr", "next_payment": TODAY.isoformat()}
    subscriptions.subscriptions({**add, "title": "Netflix", "amount": 600})
    subscriptions.subscriptions({**add, "title": "Insurance", "amount": 12000, "every": "year"})
    out = subscriptions.subscriptions({"action": "list"})
    assert "1,600.00 INR a month, 19,200.00 INR a year" in out and "insurance 12,000.00 INR, every year" in out
    assert "netflix 600.00 INR" in day_review.due_soon()
    assert "next payment" in subscriptions.subscriptions({"action": "add", "title": "gym", "amount": 5})
    assert "does not cancel" in subscriptions.subscriptions({"action": "remove", "title": "Netflix"})


def test_loans_settle_partly_then_fully():
    loan = lambda **k: loans.loans({"person": "rahul", **k})
    assert "Rahul owes you 500.00 INR" in loan(action="they_owe", amount=500, currency="INR")
    assert "owes you 300.00 INR" in loan(action="i_owe", amount=200)
    assert "owes you 200.00 INR" in loan(action="settle", amount=100)
    assert "more than" in loan(action="settle", amount=900)
    assert "are even" in loan(action="settle")
    assert "Nothing is open" in loan(action="settle")
    assert loans.loans({}) == "Nobody owes anybody anything."


def test_budget_warns_while_logging():
    spend = lambda n: expenses.expenses({"action": "add", "amount": n, "category": "food", "currency": "INR"})
    spend(10)
    budgets.budgets({"action": "set", "category": "Food", "amount": 1000})
    assert "Budget" not in spend(100)
    assert "90.00 left" in spend(800)
    assert "10.00 over" in spend(100)
    assert "food: 1,010.00 of 1,000.00 INR" in budgets.budgets({})


def test_goals():
    by = (TODAY + timedelta(days=70)).isoformat()
    assert "1.2 a week" in goals.goals({"action": "set", "title": "Read books", "amount": 12, "unit": "books", "by": by})
    assert "3 of 12 books (25%)" in goals.goals({"action": "progress", "title": "read books", "amount": 3})
    assert "reached" in goals.goals({"action": "progress", "title": "read books", "amount": 9})
    assert "no goal called" in goals.goals({"action": "progress", "title": "run", "amount": 1})


def test_health_log_adds_up_water_but_not_weight():
    log = lambda m, v, u: health_log.health_log({"action": "add", "metric": m, "value": v, "unit": u})
    log("water", 2, "glasses")
    assert "5 glasses today" in log("water", 3, "glasses")
    log("weight", 75, "kg")
    assert "74 kg" in log("weight", 74, "kg") and "-1.0" in health_log.health_log({"metric": "weight"})
    assert "in kg" in log("weight", 160, "lb")
    assert "Removed 74" in health_log.health_log({"action": "remove_last", "metric": "weight"})
    assert "number" in health_log.health_log({"action": "add", "metric": "weight"})


def test_journal_reads_by_day_and_word():
    journal.journal({"action": "write", "text": "A walk by the sea"})
    assert "walk by the sea" in journal.journal({"action": "read", "date": TODAY.isoformat()})
    assert "walk" in journal.journal({"action": "read", "text": "SEA walk"})
    assert "no such entry" in journal.journal({"action": "read", "text": "mountain"})


def test_snippets_copy(monkeypatch):
    clip = MagicMock()
    monkeypatch.setattr(snippets.pyperclip, "copy", clip)
    snippets.snippets({"action": "save", "title": "Home address", "text": "1 Main St"})
    assert "ready to paste" in snippets.snippets({"action": "copy", "title": "address"})
    clip.assert_called_once_with("1 Main St")
    assert "Did you mean" in snippets.snippets({"action": "remove", "title": "address"})


def test_flashcards_come_back_later_when_known():
    cards = [{"question": "2+2?", "answer": "4"}, {"question": "Capital of France?", "answer": "Paris"}, {"question": ""}]
    assert "Added 2" in flashcards.flashcards({"action": "add", "deck": "Mix", "cards": cards})
    assert "2+2?" in flashcards.flashcards({"action": "quiz"})
    out = flashcards.flashcards({"action": "answer", "deck": "mix", "question": "2+2?", "correct": True})
    assert "1 to go" in out and "Paris" in out
    again = flashcards.flashcards({"action": "answer", "deck": "mix", "question": "Capital of France?", "correct": False})
    assert "1 to go" in again
    assert "Nothing left" in flashcards.flashcards({"action": "answer", "deck": "mix", "question": "Capital of France?", "correct": True})
    assert "not in the deck" in flashcards.flashcards({"action": "answer", "deck": "mix", "question": "?", "correct": True})


def test_random_pick():
    pick = random_pick.random_pick
    assert pick({"kind": "coin"}) in ("heads.", "tails.")
    assert 2 <= int(pick({"kind": "dice", "count": 2}).split("Total ")[1].rstrip(".")) <= 12
    assert pick({"kind": "number", "low": 7, "high": 7}) == "7."
    teams = pick({"kind": "teams", "options": list("abcde"), "count": 2})
    names = [n for line in teams.splitlines() for n in line.split(": ")[1].split(", ")]
    assert teams.count("\n") == 1 and sorted(names) == list("abcde")
    assert "only 2" in pick({"kind": "choose", "options": ["a", "b"], "count": 3})


def test_password_is_never_in_the_reply_and_is_cleared(monkeypatch):
    clip = {}
    monkeypatch.setattr(make_password.pyperclip, "copy", lambda t: clip.update(v=t))
    monkeypatch.setattr(make_password.pyperclip, "paste", lambda: clip["v"])
    timer = MagicMock()
    monkeypatch.setattr(make_password.threading, "Timer", timer)
    out = make_password.make_password({"length": 4, "symbols": False})
    pw = clip["v"]
    assert len(pw) == 12 and pw.isalnum() and pw not in out and is_sensitive_content(pw)
    _, clear, args = timer.call_args.args
    clip["v"] = "something else"
    clear(*args)
    assert clip["v"] == "something else"
    clip["v"] = pw
    clear(*args)
    assert clip["v"] == ""


def test_qr_code(tmp_path, monkeypatch):
    monkeypatch.setattr(qr_code, "FOLDER", tmp_path / "qr")
    ui = MagicMock()
    out = qr_code.qr_code({"wifi_name": "Guest; 1", "wifi_password": "a:b"}, player=ui)
    assert (tmp_path / "qr" / "Wi-Fi-Guest-1.png").stat().st_size > 100 and "a:b" not in out
    ui.show_image_deck.assert_called_once()
    assert qr_code._wifi("Guest; 1", "a:b") == r"WIFI:T:WPA;S:Guest\; 1;P:a\:b;;"
    assert "too long" in qr_code.qr_code({"text": "x" * 5000})


def test_travel_time_refuses_a_route_across_the_sea(monkeypatch):
    place = [{"lat": "1", "lon": "2", "display_name": "X"}]
    snap = {"d": 20}
    monkeypatch.setattr(travel_time, "_get", lambda url, params: place if "nominatim" in url else {
        "routes": [{"distance": 472000, "duration": 21360}], "waypoints": [{"distance": 5}, {"distance": snap["d"]}]})
    assert travel_time.travel_time({"start": "Pune", "end": "Goa"}).startswith("472 km, about 5 h 56 min")
    snap["d"] = 5_500_000
    assert "no road" in travel_time.travel_time({"start": "London", "end": "New York"})
    place.clear()
    assert "could not find" in travel_time.travel_time({"start": "Pune", "end": "Goa"})


def test_air_quality(monkeypatch):
    def reply(host, path, **_):
        return {"geocoding-api": {"results": [{"name": "Pune", "country": "India", "latitude": 1, "longitude": 2}]},
                "air-quality-api": {"current": {"us_aqi": 109, "pm2_5": 29.9}},
                "api": {"daily": {"sunrise": ["2026-12-25T07:03"], "sunset": ["2026-12-25T18:05"],
                                  "uv_index_max": [None], "precipitation_probability_max": [0]}}}[host]
    monkeypatch.setattr(air_quality, "_get", reply)
    out = air_quality.air_quality({"city": "Pune"})
    assert "109, unhealthy for sensitive people" in out and "sunset 18:05" in out and "UV" not in out


def test_storage_report_finds_copies_and_keeps_them(tmp_path, monkeypatch):
    monkeypatch.setattr(storage_report, "is_safe_path", lambda p: True)
    (tmp_path / "sub").mkdir()
    for name, fill in (("a.bin", b"1"), ("sub/b.bin", b"1"), ("c.bin", b"2")):
        (tmp_path / name).write_bytes(fill * 1_500_000)
    out = storage_report.storage_report({"folder": str(tmp_path)})
    assert "1.5 MB could be freed" in out and "4.5 MB in 3 files" in out
    copies = next(line for line in out.splitlines() if " = " in line)
    assert "a.bin" in copies and "b.bin" in copies and "c.bin" not in copies
    assert len(list(tmp_path.rglob("*.bin"))) == 3
