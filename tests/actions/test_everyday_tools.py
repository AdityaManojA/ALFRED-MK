"""The everyday tools: lists, timer, calculate, currency, world clock, expenses, habits,
document search, meeting notes and the evening review."""
import time
import wave
from datetime import date, timedelta
from pathlib import Path
from unittest.mock import MagicMock

import pytest

from actions import (calculate, convert_currency, day_review, expenses, habits, lists, meeting_notes,
                     search_documents, timer, world_clock)
from core import store, undo


@pytest.fixture(autouse=True)
def _own_store(tmp_path, monkeypatch):
    monkeypatch.setattr(store, "DIR", tmp_path / "alfred")
    monkeypatch.setattr(undo, "_stack", [])


def test_lists_add_tick_show_and_undo():
    lists.lists({"action": "add", "list_name": "Shopping list", "items": ["milk", "bread", "milk"]})
    assert [e["text"] for e in store.load("lists", {})["shopping"]] == ["milk", "bread"]
    assert "1 open" in lists.lists({"action": "done", "list_name": "shopping", "items": ["mil"]})
    assert "[done] milk" in lists.lists({"action": "show", "list_name": "shopping"})
    assert "No single match" in lists.lists({"action": "remove", "list_name": "shopping", "items": ["eggs"]})
    lists.lists({"action": "remove", "list_name": "shopping", "items": ["bread"]})
    undo._stack[-1].undo()
    assert "bread" in lists.lists({"action": "show", "list_name": "shopping"})


def test_damaged_store_is_kept_aside_not_wiped():
    store.DIR.mkdir()
    (store.DIR / "lists.json").write_text("{broken", encoding="utf-8")
    lists.lists({"action": "add", "items": ["x"]})
    assert next(store.DIR.glob("lists.damaged-*.json")).read_text(encoding="utf-8") == "{broken"


def test_locked_store_raises_and_keeps_the_file(monkeypatch):
    lists.lists({"action": "add", "items": ["x"]})
    with monkeypatch.context() as m:
        m.setattr(Path, "read_text", MagicMock(side_effect=PermissionError))
        with pytest.raises(PermissionError):
            store.load("lists", {})
    assert store.load("lists", {})["to-do"]


def test_ticking_an_item_added_again():
    for action in ("add", "done", "add", "done"):
        out = lists.lists({"action": action, "items": ["milk", None]})
    assert "0 open" in out


def test_timer_rings_once_and_cancel_silences_it():
    ui = MagicMock()
    timer.timer({"action": "start", "seconds": 1, "label": "tea"}, player=ui)
    timer.timer({"action": "start", "seconds": 1, "label": "eggs"}, player=ui)
    assert "tea" in timer.timer({"action": "status"})
    assert "Which one" in timer.timer({"action": "cancel"})
    assert timer.timer({"action": "cancel", "label": "eggs"}) == "Cancelled."
    time.sleep(1.3)
    ui.announce.assert_called_once_with("The tea timer is finished.")
    assert timer.timer({"action": "status"}) == "No timers are running."
    for name in ("a", "b"):
        timer.timer({"action": "start", "seconds": 60, "label": name})
    assert "Which one" in timer.timer({"action": "cancel", "all": "false"})
    assert timer.timer({"action": "cancel", "label": "all"}) == "Cancelled."
    assert "length" in timer.timer({"action": "start", "seconds": "soon"})


@pytest.mark.parametrize("expression, value", [
    ("18% of 2,450", 441), ("(3+4)*sqrt(16)", 28), ("2^10", 1024), ("1,00,000 / 4", 25000),
    ("max(1,200)", 200), ("round(3.14159,2)", 3.14), ("10 % 3", 1), ("200 * 15%", 30), ("200 + 10%", 220), ("2450 - 18%", 2009),
])
def test_calculate(expression, value):
    assert calculate.evaluate(expression) == pytest.approx(value)


@pytest.mark.parametrize("bad", ["__import__('os')", "9**9**9", "1/0", "(1).real", "2 +", "'a'*9", "(-8)**0.5"])
def test_calculate_refuses_everything_else(bad):
    assert calculate.calculate({"expression": bad}).startswith(("I cannot", "I could not", "That divides"))


@pytest.mark.parametrize("n, a, b, out", [
    (6, "feet", "cm", 182.88), (100, "Celsius", "°F", 212), (1, "cup", "ml", 236.588), (10, "miles", "km", 16.0934)])
def test_convert_units(n, a, b, out):
    assert calculate.convert(n, a, b) == pytest.approx(out, rel=1e-4)
    with pytest.raises(ValueError):
        calculate.convert(1, "kg", "km")


def test_currency_uses_the_rate_and_rejects_bad_codes(monkeypatch):
    monkeypatch.setattr(convert_currency, "_rates", lambda base: {"rates": {"INR": 25.0}, "time_last_update_utc": "Fri, 25 Dec 2026 00"})
    run = convert_currency.convert_currency
    assert "5,000.00 INR" in run({"amount": 200, "from_currency": "aed", "to_currencies": ["inr"]})
    assert "three-letter" in run({"from_currency": "../x", "to_currencies": ["INR"]})
    assert "No rate for XXX" in run({"from_currency": "AED", "to_currencies": ["XXX"]})


def test_world_clock_converts_a_given_time_with_the_date():
    out = world_clock.world_clock({"zones": ["America/New_York"], "time": "06:00", "date": "2026-07-01",
                                   "from_zone": "Asia/Kolkata"})
    assert "New York: 20:30, Tuesday 30 June (9.5 hours behind)" in out
    assert "not a time zone" in world_clock.world_clock({"zones": ["Atlantis"]})


def test_expenses_totals_by_period_and_currency():
    add = lambda **k: expenses.expenses({"action": "add", **k})
    old = (date.today().replace(day=1) - timedelta(days=1)).isoformat()
    add(amount=100, currency="INR", category="Fuel", date=old)
    assert "350.00 INR this month" not in add(amount=350, category="food")
    assert expenses.totals("month")[0] == {"INR": 350}
    add(amount=20, currency="USD", category="food")
    assert expenses.totals("all")[0] == {"INR": 450, "USD": 20}
    assert expenses.totals("all", "fuel")[2] == 1
    assert "Removed 20.00" in expenses.expenses({"action": "remove_last"})
    assert "How much" in add(amount=-5)


def test_habit_streak():
    today = date(2026, 3, 10)
    days = [(today - timedelta(days=n)).isoformat() for n in (1, 2, 3, 5)]
    assert habits.streak(days, today) == 3
    assert habits.streak(days + [today.isoformat()], today) == 4
    assert habits.streak([], today) == 0
    habits.habits({"action": "add", "habit": "workout"})
    assert "Streak: 1 day." in habits.habits({"action": "done", "habit": "my workout"})
    habits.habits({"action": "add", "habit": "evening workout stretch"})
    assert "not tracking" in habits.habits({"action": "remove", "habit": "work"})
    habits.habits({"action": "done", "habit": "eat"})
    assert list(store.load("habits", {})) == ["workout", "evening workout stretch", "eat"]


def test_search_reads_inside_files(tmp_path, monkeypatch):
    (tmp_path / "a.md").write_text("The deposit is due in May", encoding="utf-8")
    (tmp_path / "deposit.md").write_text("nothing here", encoding="utf-8")
    monkeypatch.setattr(search_documents.platform, "system", lambda: "Linux")
    monkeypatch.setattr(search_documents, "is_safe_path", lambda p: True)     # Windows keeps its temp folder off limits
    out = search_documents.search_documents({"words": "deposit may", "folder": str(tmp_path)})
    assert "a.md" in out and "deposit.md" not in out
    assert "No document" in search_documents.search_documents({"words": "zebra", "folder": str(tmp_path)})
    # Without a named folder, code projects are left out.
    (tmp_path / "repo" / ".git").mkdir(parents=True)
    (tmp_path / "repo" / "b.md").write_text("deposit may", encoding="utf-8")
    monkeypatch.setattr(search_documents, "_resolve_path", lambda raw: tmp_path if raw == "documents" else tmp_path / "none")
    out = search_documents.search_documents({"words": "deposit may"})
    assert "a.md" in out and "b.md" not in out


class _Mic:
    sample_rate = 16000
    sub = None

    def is_running(self):
        return True

    def subscribe(self, fn):
        self.sub = fn
        return 7

    def unsubscribe(self, token):
        assert token == 7
        self.sub = None


def test_meeting_is_recorded_and_written_up(tmp_path, monkeypatch):
    mic, ui = _Mic(), MagicMock(muted=False)
    monkeypatch.setattr(meeting_notes, "FOLDER", tmp_path)
    monkeypatch.setattr(meeting_notes, "get_shared_audio_stream", lambda: mic)
    monkeypatch.setattr(meeting_notes, "_PIECE_S", 1)
    asked = []

    def text(contents, **_):
        asked.append(contents)
        return "Speaker 1: ship on Friday" if isinstance(contents, list) else "We ship on Friday."

    monkeypatch.setattr("core.gemini.text", text)
    assert meeting_notes.meeting_notes({"action": "start", "title": "Launch/plan"}, player=ui).startswith("Recording")
    assert "already" in meeting_notes.meeting_notes({"action": "start"}, player=ui)
    mic.sub(b"\1\0" * 24000)
    ui.muted = True
    mic.sub(b"\2\0" * 24000)                          # muted: not recorded
    meeting_notes.meeting_notes({"action": "stop"}, player=ui)
    for _ in range(50):
        if ui.announce.called:
            break
        time.sleep(0.05)
    assert "ready" in ui.announce.call_args.args[0] and mic.sub is None and not meeting_notes.is_recording()
    recording = next(tmp_path.glob("*.wav"))
    with wave.open(str(recording)) as w:
        assert w.getnframes() == 24000
    assert sum(isinstance(a, list) for a in asked) == 2   # 1.5 s in one-second pieces
    notes = recording.with_suffix(".md").read_text(encoding="utf-8")
    assert "We ship on Friday." in notes and notes.count("Speaker 1") == 2


def test_failed_write_up_keeps_the_recording(tmp_path, monkeypatch):
    path = tmp_path / "m.wav"
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1), w.setsampwidth(2), w.setframerate(16000), w.writeframes(b"\0\0" * 100)
    monkeypatch.setattr("core.gemini.text", lambda *a, **k: "")
    ui = MagicMock()
    meeting_notes._write_up_and_tell(path, "M", ui)
    assert "could not" in ui.announce.call_args.args[0] and path.exists() and not path.with_suffix(".md").exists()


def test_day_review_gathers_the_day(monkeypatch):
    lists.lists({"action": "add", "items": ["report", "call bank"]})
    lists.lists({"action": "done", "items": ["report"]})
    habits.habits({"action": "add", "habit": "reading"})
    expenses.expenses({"action": "add", "amount": 50, "currency": "INR"})
    monkeypatch.setattr(day_review, "_calendar", lambda d: ["09:00 Dentist"] if d > date.today() else [])
    monkeypatch.setattr(day_review, "lookup", lambda _: None)
    out = day_review.day_review({})
    for part in ("Ticked off the to-do list: report", "Still open: call bank", "0 of 1 done", "50.00 INR", "Tomorrow: 09:00 Dentist"):
        assert part in out


def test_every_tool_is_discovered():
    from core.action_loader import discover_actions
    names = discover_actions(Path(lists.__file__).parent, logger=lambda _m: None).names()
    assert {"lists", "timer", "calculate", "convert_currency", "world_clock", "expenses", "habits",
            "search_documents", "meeting_notes", "day_review"} <= names
