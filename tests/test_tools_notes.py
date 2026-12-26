from __future__ import annotations

import datetime as dt
import sys
import types

import pytest

import alfred.tools.notes as notes
from alfred import paths, store
from alfred.bus import ConfirmRequested, ShowContent

TODAY = dt.date.today()


def seed(name: str, value) -> None:
    store.change(name, type(value)(), lambda d: d.extend(value) if isinstance(d, list)
                 else d.update(value))


@pytest.fixture
def clipboard(monkeypatch):
    """A fake pyperclip; .text is the clipboard, .fail makes every call raise."""
    fake = types.SimpleNamespace(text="", fail=False)

    def guard() -> None:
        if fake.fail:
            raise RuntimeError("no clipboard mechanism")

    def paste() -> str:
        guard()
        return fake.text

    def copy(text: str) -> None:
        guard()
        fake.text = text

    monkeypatch.setitem(sys.modules, "pyperclip", types.SimpleNamespace(paste=paste, copy=copy))
    return fake


def test_schemas_match_legacy(assert_matches_legacy):
    for name in ("lists", "journal", "snippets", "intel_notes", "important_dates"):
        assert_matches_legacy(name)


# ---- lists ----
def test_lists_every_action_and_undo(call_tool, fake_store, fake_bus):
    assert call_tool("lists", action="show") == "The to-do list is empty."
    assert call_tool("lists", action="add", list_name="Shopping List",
                     items=["Milk", "Oat milk", "Bread", "milk"]) == \
        "Added: Milk, Oat milk, Bread, milk. 3 open on the shopping list."
    assert call_tool("lists", action="add", list_name="todo", items="Call the bank") == \
        "Added: Call the bank. 1 open on the to-do list."
    assert call_tool("lists", action="done", list_name="shopping", items=["bread"]) == \
        "Ticked off: Bread. 2 open on the shopping list."
    assert call_tool("lists", action="show", list_name="shopping") == \
        "shopping list:\nMilk\nOat milk\n[done] Bread"
    assert fake_bus.last(ShowContent) == ShowContent("Shopping list",
                                                     "Milk\nOat milk\n[done] Bread")
    assert call_tool("lists", action="clear_done", list_name="shopping") == \
        "Removed 1 finished items from the shopping list."
    assert call_tool("lists", action="remove", list_name="shopping", items=["oat"]) == \
        "Removed: Oat milk. 1 open on the shopping list."
    assert store.undo() == "Undone: remove on the shopping list"
    assert store.load("lists", {}) == {
        "shopping": [{"text": "Milk", "done": False}, {"text": "Oat milk", "done": False}],
        "to-do": [{"text": "Call the bank", "done": False}]}
    for alias in ("tasks", "to do", "To-Do list"):
        assert call_tool("lists", action="show", list_name=alias) == "to-do list:\nCall the bank"
    assert call_tool("lists", action="show", list_name="packing") == \
        "The packing list is empty. Lists with something on them: shopping, to-do."


def test_lists_ambiguous_item_asks_and_changes_nothing(call_tool, fake_store):
    legacy = {"shopping": [{"text": "Milk", "done": False}, {"text": "Oat milk", "done": False},
                           {"text": "Eggs", "done": True}], "empty": []}
    seed("lists", legacy)
    assert call_tool("lists", action="done", list_name="shopping", items=["mil"]) == \
        "No single match on the shopping list for: mil. Which one? 2 open on the shopping list."
    assert "No single match" in call_tool("lists", action="remove", list_name="nowhere",
                                          items=["x"])
    assert store.load("lists", {}) == legacy and store.undo_labels() == []
    assert call_tool("lists", action="done", list_name="shopping", items=["milk"]) == \
        "Ticked off: Milk. 1 open on the shopping list."         # the exact text wins
    data = store.load("lists", {})
    assert data["shopping"][0] == {"text": "Milk", "done": True}
    assert data["shopping"][1:] == legacy["shopping"][1:] and data["empty"] == []


def test_lists_bad_input(call_tool, fake_store):
    assert call_tool("lists", action="add") == "Which item?"
    assert "Unknown action" in call_tool("lists", action="sort")
    assert store.load("lists", {}) == {}


def test_lists_may_repeat_five_times():
    from alfred.tools import registry
    assert registry.get("lists").repeat == 5


# ---- journal ----
def test_journal_write_read_and_undo(call_tool, fake_store, fake_bus):
    legacy = [{"at": "2026-03-06T21:15", "text": "Booked the trip to Goa."},
              {"at": "2026-03-07T08:00", "text": "Slept badly."}]
    seed("journal", legacy)
    assert call_tool("journal", action="write", text="Started the new job.") == \
        "Written in your journal."
    log = store.load("journal", [])
    assert log[:2] == legacy and log[2]["text"] == "Started the new job."
    assert log[2]["at"].startswith(TODAY.isoformat()) and len(log[2]["at"]) == 16
    assert call_tool("journal", action="read", date="2026-03-06") == \
        "Friday, 06 March 2026, 21:15\nBooked the trip to Goa."
    assert call_tool("journal", action="read", text="TRIP goa").endswith("Booked the trip to Goa.")
    assert call_tool("journal", action="read").count("\n\n") == 2
    assert fake_bus.last(ShowContent).title == "Journal"
    assert store.undo() == "Undone: journal entry"
    assert store.load("journal", []) == legacy


def test_journal_bad_input(call_tool, fake_store):
    assert call_tool("journal", action="write") == "What should I write?"
    assert call_tool("journal", action="read", date="last Friday").startswith("I need dates as")
    assert call_tool("journal", action="read", text="unicorn") == \
        "There is no such entry in your journal."


# ---- snippets ----
def test_snippets_save_copy_list_remove_and_undo(call_tool, fake_store, clipboard):
    seed("snippets", {"invoice footer": "Pay within 14 days.\nThank you."})
    assert call_tool("snippets", action="save", title="Home_Address", text="12 Lake Road") == \
        "Saved 'home address'."
    clipboard.text = "IBAN 123"
    assert call_tool("snippets", action="save", title="bank", from_clipboard=True) == \
        "Saved 'bank'."
    assert call_tool("snippets", action="save", title="bank", text="IBAN 456") == "Replaced 'bank'."
    assert store.undo() == "Undone: text 'bank'"
    assert store.load("snippets", {}) == {"invoice footer": "Pay within 14 days.\nThank you.",
                                          "home address": "12 Lake Road", "bank": "IBAN 123"}
    assert call_tool("snippets", action="list") == \
        "Saved texts: invoice footer, home address, bank."
    assert call_tool("snippets", action="copy", title="address") == \
        "'home address' is on the clipboard, ready to paste."
    assert clipboard.text == "12 Lake Road"
    assert call_tool("snippets", action="remove", title="address") == \
        "Did you mean 'home address'? Say its full name to remove it."
    assert call_tool("snippets", action="remove", title="home address") == "Removed 'home address'."
    assert "home address" not in store.load("snippets", {})
    store.undo()
    assert store.load("snippets", {})["home address"] == "12 Lake Road"


def test_snippets_bad_input_and_clipboard_failure(call_tool, fake_store, clipboard):
    assert call_tool("snippets", action="list") == "No saved texts yet."
    assert call_tool("snippets", action="copy") == "Which text?"
    assert call_tool("snippets", action="save", title="a") == "What is the text?"
    seed("snippets", {"home address": "x", "work address": "y"})
    assert call_tool("snippets", action="copy", title="address") == \
        "No single match for 'address'. Saved texts: home address, work address."
    clipboard.fail = True
    assert call_tool("snippets", action="copy", title="home address") == \
        "I could not reach the clipboard."
    assert call_tool("snippets", action="save", title="new", from_clipboard=True) == \
        "I could not reach the clipboard."
    assert "new" not in store.load("snippets", {})


# ---- intel_notes ----
OLD_NOTE = {"title": "Old", "content": "kept", "type": "note", "time": "09:00:00",
            "date": "2026-01-02"}


def test_intel_notes_add_list_and_undo(call_tool, fake_store, fake_bus):
    path = paths.intel_notes_file()
    fake_store.files[path] = [dict(OLD_NOTE)]
    assert call_tool("intel_notes", content="https://example.com/a") == \
        "Link saved: 'https://example.com/a'."
    assert fake_bus.last(ShowContent) == ShowContent("https://example.com/a",
                                                     "https://example.com/a")
    assert call_tool("intel_notes", action="add", title="Plan", content="x " * 40) == \
        "Note saved: 'Plan'."
    saved = fake_store.files[path]
    assert saved[0] == OLD_NOTE and len(saved) == 3
    assert set(saved[1]) == set(OLD_NOTE) and saved[1]["date"] == TODAY.isoformat()
    assert (saved[1]["type"], saved[2]["type"]) == ("link", "note")
    out = call_tool("intel_notes", action="list", content="all")
    assert out.startswith("3 notes, newest last:\nOld (note, 2026-01-02)\n")
    assert fake_bus.last(ShowContent).title == "Notes"
    assert "kept" in fake_bus.last(ShowContent).text
    assert store.undo() == "Undone: note 'Plan'"
    assert len(fake_store.files[path]) == 2


def test_intel_notes_types_title_and_cap(call_tool, fake_store):
    assert notes._note_type("```py\nx = 1\n```", "") == "code"
    assert notes._note_type('{"a": 1}', "") == "data"
    assert notes._note_type("name: a\nage: 2\ncity: c", "") == "data"
    assert notes._note_type("https://x.test", "NOTE") == "note"
    long = "A very long first line that keeps going well past forty characters\nsecond"
    assert call_tool("intel_notes", content=long) == \
        "Note saved: 'A very long first line that keeps going ...'."
    path = paths.intel_notes_file()
    fake_store.files[path] = [dict(OLD_NOTE, title=str(i)) for i in range(200)]
    call_tool("intel_notes", content="newest")
    saved = fake_store.files[path]
    assert len(saved) == 200 and saved[0]["title"] == "1" and saved[-1]["content"] == "newest"


def test_intel_notes_clear_waits_for_the_click(call_tool, fake_store, fake_bus, confirm):
    path = paths.intel_notes_file()
    assert call_tool("intel_notes", action="clear", content="all") == "There are no notes."
    assert call_tool("intel_notes", action="list", content="all") == "There are no notes."
    fake_store.files[path] = [dict(OLD_NOTE)]
    out = call_tool("intel_notes", action="clear", content="all")
    assert out.startswith("[CONFIRMATION_PENDING]")
    asked = fake_bus.last(ConfirmRequested)
    assert asked.key == "clear_notes" and "1 saved notes" in asked.detail
    assert fake_store.files[path] == [OLD_NOTE]
    confirm.resolve("clear_notes", False)
    assert fake_store.files[path] == [OLD_NOTE]
    call_tool("intel_notes", action="clear", content="all")
    confirm.resolve("clear_notes", True)
    assert fake_store.files[path] == []
    assert store.undo() == "Undone: clear all notes"
    assert fake_store.files[path] == [OLD_NOTE]


def test_intel_notes_bad_input(call_tool, fake_store):
    assert call_tool("intel_notes", action="add") == "Missing: content."
    assert "Unknown action" in call_tool("intel_notes", action="shred", content="x")
    assert paths.intel_notes_file() not in fake_store.files


# ---- important_dates ----
def test_dates_add_upcoming_remove_and_undo(call_tool, fake_store, fake_bus):
    soon = TODAY + dt.timedelta(days=3)
    born = soon.replace(year=soon.year - 30) if (soon.month, soon.day) != (2, 29) else None
    if born is None:                       # run on 26 Feb of a leap year: shift a day
        soon += dt.timedelta(days=1)
        born = soon.replace(year=soon.year - 30)
    legacy = [{"title": "Passport expiry", "date": (TODAY + dt.timedelta(days=40)).isoformat(),
               "yearly": False, "year_known": True},
              {"title": "Old deadline", "date": "2020-01-01", "yearly": False, "year_known": True}]
    seed("dates", legacy)
    assert call_tool("important_dates", action="add", title="Mum's birthday",
                     date=born.isoformat()) == \
        f"Noted: Mum's birthday, {soon:%A, %d %B %Y}, in 3 days."
    assert call_tool("important_dates", action="add", title="Sam", date=f"{TODAY:%m-%d}") == \
        f"Noted: Sam, {TODAY:%A, %d %B %Y}, today."
    data = store.load("dates", [])
    assert data[:2] == legacy
    assert data[2] == {"title": "Mum's birthday", "date": born.isoformat(), "yearly": True,
                       "year_known": True}
    assert data[3] == {"title": "Sam", "date": f"2000-{TODAY:%m-%d}", "yearly": True,
                       "year_known": False}
    text = call_tool("important_dates", action="upcoming")
    assert text == "Sam: today\nMum's birthday (30 years): in 3 days\nPassport expiry: in 40 days"
    assert fake_bus.last(ShowContent) == ShowContent("Important dates", text)
    assert call_tool("important_dates", action="upcoming", title="mum") == \
        "Mum's birthday (30 years): in 3 days"
    # Adding the same title again replaces it instead of making a second entry.
    call_tool("important_dates", action="add", title="sam", date="2030-01-05", yearly=False)
    assert [e["title"] for e in store.load("dates", [])].count("sam") == 1
    assert len(store.load("dates", [])) == 4
    assert call_tool("important_dates", action="remove", title="SAM") == "Removed SAM."
    assert store.undo() == "Undone: remove SAM"
    assert len(store.load("dates", [])) == 4
    assert call_tool("important_dates", action="remove", title="nobody") == \
        "There is no date called 'nobody'."


def test_dates_29_february(call_tool, fake_store):
    leap = {"title": "Leo", "date": "2000-02-29", "yearly": True, "year_known": True}
    assert notes._next(leap, dt.date(2027, 1, 10)) == dt.date(2027, 2, 28)
    assert notes._next(leap, dt.date(2027, 3, 1)) == dt.date(2028, 2, 29)
    assert notes._next(leap, dt.date(2028, 2, 1)) == dt.date(2028, 2, 29)
    seed("dates", [leap])
    assert notes.coming(30, dt.date(2027, 2, 20)) == [(8, "Leo (27 years)")]
    assert notes.coming(5, dt.date(2027, 2, 20)) == []
    # MM-DD accepts 29 February because the placeholder year 2000 is a leap year.
    assert call_tool("important_dates", action="add", title="Ada", date="02-29").startswith(
        "Noted: Ada, ")
    assert store.load("dates", [])[1] == {"title": "Ada", "date": "2000-02-29", "yearly": True,
                                          "year_known": False}
    assert "Ada" in [text for _, text in notes.coming(366)]          # no age without a year


def test_dates_count(call_tool, fake_store):
    assert call_tool("important_dates", action="count", date="2027-01-01",
                     other_date="2027-03-01") == \
        "59 days (8 weeks and 3 days) between 01 January 2027 and Monday, 01 March 2027."
    assert call_tool("important_dates", action="count", date="2027-01-01", days=90) == \
        "Thursday, 01 April 2027."
    assert call_tool("important_dates", action="count", days=-1) == \
        f"{TODAY - dt.timedelta(days=1):%A, %d %B %Y}."
    ahead = TODAY + dt.timedelta(days=10)
    assert call_tool("important_dates", action="count", date=ahead.isoformat()).startswith(
        "10 days (1 weeks and 3 days) between ")


def test_dates_bad_input(call_tool, fake_store):
    assert call_tool("important_dates", action="add", title="x", date="3 May").startswith(
        "I need dates as YYYY-MM-DD")
    assert call_tool("important_dates", action="add", title="x") == \
        "What is the occasion, and on which date?"
    assert call_tool("important_dates", action="count", date="05-03") == \
        "Which date? I need it with its year."
    assert call_tool("important_dates", action="upcoming") == "No dates are coming up."
    assert store.load("dates", []) == []
