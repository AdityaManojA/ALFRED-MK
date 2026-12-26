from __future__ import annotations

import datetime as dt

import alfred.tools.trackers as trackers
from alfred import store
from alfred.bus import ShowContent

TODAY = dt.date.today()


def day(back: int = 0) -> str:
    return (TODAY - dt.timedelta(days=back)).isoformat()


def seed(name: str, value) -> None:
    store.change(name, type(value)(), lambda d: d.extend(value) if isinstance(d, list)
                 else d.update(value))


def test_schemas_match_legacy(assert_matches_legacy):
    for name in ("habits", "goals", "health_log", "flashcards"):
        assert_matches_legacy(name)


# ---- habits ----
def test_habit_add_done_status_remove_and_undo(call_tool, fake_store):
    assert "No habits yet" in call_tool("habits", action="status")
    assert call_tool("habits", action="add", habit="Reading") == "Tracking 'reading'."
    assert call_tool("habits", action="done", habit="reading", yesterday=True) == \
        "'reading' ticked. Streak: 1 day."
    assert call_tool("habits", action="done", habit="my reading") == \
        "'reading' ticked. Streak: 2 days."
    assert call_tool("habits", action="status") == "reading: done today, streak 2"
    assert store.load("habits", {}) == {"reading": [day(1), day()]}
    assert call_tool("habits", action="remove", habit="reading") == "Stopped tracking reading."
    assert store.undo() == "Undone: remove habit reading"
    assert "reading" in store.load("habits", {})
    assert call_tool("habits", action="remove", habit="chess") == \
        "There is no habit called 'chess'."


def test_habit_bad_input(call_tool, fake_store):
    assert call_tool("habits", action="done") == "Which habit?"
    assert "Unknown action" in call_tool("habits", action="dance", habit="x")
    assert store.load("habits", {}) == {}


def test_habit_streak_across_a_gap():
    assert trackers.streak([day(5), day(4), day(2), day(1), day(0)], TODAY) == 3
    assert trackers.streak([day(2), day(1)], TODAY) == 2      # today not ticked yet
    assert trackers.streak([day(3), day(2)], TODAY) == 0


def test_habit_ambiguous_match_asks(call_tool, fake_store):
    legacy = {"morning run": [day(1)], "evening run": []}
    seed("habits", legacy)
    assert call_tool("habits", action="done", habit="run") == \
        "Which habit do you mean: morning run, evening run?"
    assert store.load("habits", {}) == legacy and store.undo_labels() == []
    assert "'morning run' ticked. Streak: 2 days." == \
        call_tool("habits", action="done", habit="the morning run")
    assert store.load("habits", {}) == {"morning run": [day(1), day()], "evening run": []}


# ---- goals ----
def test_goal_set_progress_status_remove_and_undo(call_tool, fake_store, fake_bus):
    assert "No goals yet" in call_tool("goals", action="status")
    assert call_tool("goals", action="set", title="Read Books", amount=12, unit="books") == \
        "read books: 0 of 12 books (0%)."
    assert call_tool("goals", action="progress", title="read books", amount="3") == \
        "read books: 3 of 12 books (25%)."
    assert store.load("goals", {}) == {
        "read books": {"aim": 12.0, "done": 3.0, "by": "", "unit": "books"}}
    assert call_tool("goals", action="status") == "read books: 3 of 12 books (25%)"
    assert fake_bus.last(ShowContent).title == "Goals"
    assert call_tool("goals", action="progress", title="read books", amount=9).endswith("reached.")
    store.undo()
    assert store.load("goals", {})["read books"]["done"] == 3.0
    assert call_tool("goals", action="remove", title="read books") == \
        "Removed the goal 'read books'."
    assert call_tool("goals", action="remove", title="read books") == \
        "There is no goal called 'read books'."


def test_goal_deadline_and_legacy_shape_survive(call_tool, fake_store):
    by = (TODAY + dt.timedelta(days=70)).isoformat()
    legacy = {"save": {"aim": 50000, "done": 20000, "by": by, "unit": "INR"},
              "run": {"aim": 100.0, "done": 0, "by": "", "unit": "km"}}
    seed("goals", legacy)
    assert call_tool("goals", action="progress", title="run", amount=5) == \
        "run: 5 of 100 km (5%)."
    assert store.load("goals", {})["save"] == legacy["save"]
    assert f"save: 20,000 of 50,000 INR (40%), 3,000 a week to make it by {by}" in \
        call_tool("goals", action="status")


def test_goal_bad_input(call_tool, fake_store):
    assert call_tool("goals", action="set", title="x") == "How much?"
    assert call_tool("goals", action="set", title="x", amount="lots") == "'lots' is not a number."
    assert call_tool("goals", action="set", title="x", amount=5, by="June") == \
        "I need the date as YYYY-MM-DD."
    assert call_tool("goals", action="progress", amount=1) == "Which goal?"
    assert "no goal called 'x'" in call_tool("goals", action="progress", title="x", amount=1)
    assert store.load("goals", {}) == {}


# ---- health_log ----
def test_health_add_summary_remove_last_and_undo(call_tool, fake_store, fake_bus):
    assert call_tool("health_log", action="summary") == "Nothing is logged yet."
    assert call_tool("health_log", action="add", metric="Weight", value=74, unit="KG") == \
        f"Logged. weight: 74 kg on {day()}."
    out = call_tool("health_log", action="add", metric="weight", value="73.5")
    assert out == f"Logged. weight: 73.5 kg on {day()}, average 73.75, change -0.5 since {day()}."
    call_tool("health_log", action="add", metric="water", value=2, unit="glasses")
    call_tool("health_log", action="add", metric="water", value=3)
    assert call_tool("health_log", action="summary", metric="water", days=7) == \
        "water: 5 glasses today, 5 on average over 1 logged days"
    assert fake_bus.last(ShowContent).title == "Health log"
    assert call_tool("health_log", action="summary").count("\n") == 1
    assert call_tool("health_log", action="remove_last", metric="water") == "Removed 3 from water."
    assert store.undo() == "Undone: remove last water"
    assert [e["value"] for e in store.load("health", {})["water"]] == [2.0, 3.0]
    assert call_tool("health_log", action="remove_last", metric="steps") == \
        "Nothing is logged for 'steps'."


def test_health_unit_must_stay_the_same_and_legacy_shape_survives(call_tool, fake_store):
    legacy = {"weight": [{"at": f"{day(40)}T08:00", "value": 76.0, "unit": "kg"}],
              "mood": [{"at": f"{day(1)}T21:30", "value": 7.0, "unit": ""}]}
    seed("health", legacy)
    out = call_tool("health_log", action="add", metric="weight", value=165, unit="lbs")
    assert out.startswith("weight is logged in kg.")
    assert "plain numbers" in call_tool("health_log", action="add", metric="mood", value=8,
                                        unit="points")
    assert store.load("health", {}) == legacy
    assert call_tool("health_log", action="summary", metric="weight", days=7) == \
        "weight: nothing in the last 7 days"
    call_tool("health_log", action="add", metric="mood", value=8)
    data = store.load("health", {})
    assert data["weight"] == legacy["weight"] and data["mood"][0] == legacy["mood"][0]
    assert set(data["mood"][1]) == {"at", "value", "unit"}


def test_health_bad_input(call_tool, fake_store):
    assert call_tool("health_log", action="add", metric="weight") == \
        "What did you measure, and what was it?"
    assert call_tool("health_log", action="add", metric="weight", value="heavy") == \
        "'heavy' is not a number."
    assert store.load("health", {}) == {}


# ---- flashcards ----
CARDS = [{"question": "Capital of France?", "answer": "Paris"},
         {"question": "Capital of Spain?", "answer": "Madrid"}]


def test_flashcards_add_decks_quiz_remove_and_undo(call_tool, fake_store):
    assert "No cards yet" in call_tool("flashcards", action="decks")
    assert call_tool("flashcards", action="add", deck="Capitals", cards=CARDS) == \
        "Added 2 cards to 'capitals', now 2."
    assert call_tool("flashcards", action="add", deck="capitals", cards=CARDS[:1]) == \
        "Added 0 cards to 'capitals', now 2."
    assert call_tool("flashcards", action="decks") == "capitals: 2 cards, 2 to practise today"
    out = call_tool("flashcards", action="quiz")           # the only deck is implied
    assert out.startswith("2 to go. Question: Capital of France? | Answer")
    assert out.endswith("Paris")
    assert call_tool("flashcards", action="remove") == "Which deck should I remove?"
    assert call_tool("flashcards", action="remove", deck="capitals") == \
        "Removed the deck 'capitals'."
    assert store.undo() == "Undone: remove deck capitals"
    assert len(store.load("flashcards", {})["capitals"]) == 2


def test_flashcards_leitner_promotion_demotion_and_next_card(call_tool, fake_store):
    legacy = {"capitals": [{"q": "Capital of France?", "a": "Paris", "box": 2, "due": day(1)},
                           {"q": "Capital of Spain?", "a": "Madrid", "box": 0, "due": day()},
                           {"q": "Capital of Peru?", "a": "Lima", "box": 6, "due": day()}]}
    seed("flashcards", legacy)
    out = call_tool("flashcards", action="answer", deck="capitals",
                    question="capital of france?", correct=True)
    assert out.startswith("Noted. 2 to go. Question: Capital of Spain?")
    cards = {c["q"]: c for c in store.load("flashcards", {})["capitals"]}
    assert cards["Capital of France?"] == {
        "q": "Capital of France?", "a": "Paris", "box": 3, "due": day(-7)}
    assert cards["Capital of Spain?"] == legacy["capitals"][1]
    # A miss drops to box 0, stays due today and goes to the back of the deck.
    out = call_tool("flashcards", action="answer", deck="capitals",
                    question="Capital of Spain?", correct=False)
    assert out.startswith("Noted. 2 to go. Question: Capital of Peru?")
    deck = store.load("flashcards", {})["capitals"]
    assert deck[-1] == {"q": "Capital of Spain?", "a": "Madrid", "box": 0, "due": day()}
    # The top box does not overflow.
    call_tool("flashcards", action="answer", deck="capitals", question="Capital of Peru?",
              correct=True)
    peru = store.load("flashcards", {})["capitals"][-1]
    assert (peru["box"], peru["due"]) == (6, day(-90))
    store.undo()
    assert store.load("flashcards", {})["capitals"] == deck
    out = call_tool("flashcards", action="answer", deck="capitals", question="Capital of Spain?",
                    correct=True)
    assert out.startswith("Noted. 1 to go. Question: Capital of Peru?")
    out = call_tool("flashcards", action="answer", deck="capitals", question="Capital of Peru?",
                    correct=True)
    assert out == f"Noted. Nothing left to practise in 'capitals' today. " \
                  f"The next card is due {day(-1)}."


def test_flashcards_bad_input(call_tool, fake_store):
    assert call_tool("flashcards", action="add", deck="x", cards=[{"question": "q"}]) == \
        "I need at least one card with a question and an answer."
    assert call_tool("flashcards", action="quiz") == "Which deck? You have: none."
    call_tool("flashcards", action="add", deck="a", cards=CARDS)
    call_tool("flashcards", action="add", deck="b", cards=CARDS)
    assert call_tool("flashcards", action="quiz") == "Which deck? You have: a, b."
    assert call_tool("flashcards", action="answer", deck="a", question="Capital of France?") == \
        "Was the answer correct?"
    assert "not in the deck" in call_tool("flashcards", action="answer", deck="a",
                                          question="Capital of Mars?", correct=True)
