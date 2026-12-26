from __future__ import annotations

import datetime as dt
import json

import pytest

from alfred import AlfredError, paths
from alfred.memory import HEADER, INDEX_HEADER, LongTermMemory

TODAY = dt.date.today().isoformat()
LEGACY = {
    "identity": {"name": {"value": "Aditya", "updated": "2026-01-02"},
                 "language": "Malayalam",                       # bare string, old version
                 "favourite_team": {"value": "Kerala Blasters", "updated": "2026-01-03"}},
    "preferences": {"coffee": {"value": "black, no sugar", "updated": "2026-05-01"}},
    "projects": {}, "relationships": {}, "wishes": {}, "notes": {"old": "a bare note"},
    "interests": {"chess": {"value": "plays the London system", "updated": "2026-04-01"}},
    "sessions": [{"date": "2026-12-01", "summary": "talked about chess"}],
    "monitors": {"ai_news": {"topic": "AI news", "added": "2026-11-01", "last_check": "",
                             "last_hash": ""}},
}


def write(data) -> LongTermMemory:
    path = paths.memory_file()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data), encoding="utf-8")
    return LongTermMemory()


def on_disk() -> dict:
    return json.loads(paths.memory_file().read_text(encoding="utf-8"))


def test_round_trip_keeps_unknown_categories_bare_strings_and_sections():
    m = write(LEGACY)
    assert m.save("Preferences", "tea", "green") == "Remembered tea."
    data = on_disk()
    assert data["preferences"]["tea"] == {"value": "green", "updated": TODAY}
    expected = json.loads(json.dumps(LEGACY))
    expected["preferences"]["tea"] = {"value": "green", "updated": TODAY}
    assert data == expected                              # nothing else moved
    assert list(data) == list(LEGACY)                    # key order too
    assert m.get("identity", "language") == "Malayalam"
    assert m.get("notes", "old") == "a bare note"
    assert m.get("interests", "chess") == "plays the London system"
    assert m.get("notes", "missing") is None and m.get("nope", "x") is None


def test_write_is_atomic_and_legacy_formatted():
    m = LongTermMemory()                                 # no file, no directory yet
    m.save("notes", "café", "likes ☕")
    path = paths.memory_file()
    text = path.read_text(encoding="utf-8")
    assert "☕" in text and text.endswith("\n") and '\n  "notes"' in text   # indent 2, utf-8
    assert [p.name for p in path.parent.iterdir()] == ["long_term.json"]    # no temp left


def test_same_value_does_not_rewrite(fake_store):
    m = LongTermMemory()
    m.save("notes", "a", "one")
    m.save("notes", "a", "one")
    assert fake_store.writes == 1
    m.save("notes", "a", "two")
    assert fake_store.writes == 2 and m.get("notes", "a") == "two"


def test_value_cap_and_bad_input():
    m = LongTermMemory()
    m.save("notes", "long", "x" * 500)
    value = m.get("notes", "long")
    assert len(value) == 380 and value.endswith("…")
    for cat, key, value in (("notes", "", "v"), ("notes", "k", " "), ("sessions", "k", "v"),
                            ("monitors", "k", "v")):
        with pytest.raises(AlfredError):
            m.save(cat, key, value)
    assert "sessions" not in on_disk()


def test_model_invented_category_is_accepted_and_empty_category_is_notes():
    m = LongTermMemory()
    m.save("Fun Facts", "pet", "a cat named Miso")
    m.save("", "x", "y")
    assert on_disk()["fun_facts"]["pet"]["value"] == "a cat named Miso"
    assert m.get("notes", "x") == "y"


def test_forget():
    m = write(LEGACY)
    assert m.forget("notes", "old") is True
    assert m.forget("notes", "old") is False
    assert m.forget("monitors", "ai_news") is False      # not a fact category
    assert "ai_news" in on_disk()["monitors"] and "old" not in on_disk()["notes"]


def test_search_ranking_exact_key_then_key_part_then_value_then_category():
    m = write({
        "notes": {"coffee": {"value": "likes it black"},
                  "coffee_shop": {"value": "the one on MG Road"},
                  "morning": {"value": "starts with coffee"},
                  "zzz": {"value": "unrelated"}},
        "coffee_things": {"mug": {"value": "blue"}},
        "sessions": [{"date": "x", "summary": "coffee"}],
        "monitors": {"coffee": {"topic": "coffee"}},
    })
    assert m.search("coffee", limit=10) == [
        ("notes", "coffee", "likes it black"),            # exact key: 10
        ("notes", "coffee_shop", "the one on MG Road"),   # key substring: 6
        ("notes", "morning", "starts with coffee"),       # value substring: 3
        ("coffee_things", "mug", "blue"),                 # category: 1
    ]
    assert m.search("coffee", limit=2) == m.search("coffee", limit=10)[:2]
    assert m.search("quantum") == []
    assert len(m.search("", limit=50)) == 5               # empty query lists every fact
    assert LongTermMemory().search("anything") == []


def test_prompt_block_identity_in_full_and_header():
    block = write(LEGACY).prompt_block()
    lines = block.splitlines()
    assert lines[0] == HEADER
    assert HEADER == ("[WHAT YOU KNOW ABOUT THIS PERSON — use naturally, never recite "
                      "like a list]")
    assert "Name: Aditya" in lines
    assert any(l.startswith("Has spoken to you in: Malayalam (an observation") for l in lines)
    assert "Favourite Team: Kerala Blasters" in lines
    assert "Preferences:" in lines and "  - Coffee: black, no sugar" in lines
    assert "Interests:" in lines and "  - Chess: plays the London system" in lines
    assert "Notes:" in lines and "  - Old: a bare note" in lines
    assert "AI news" not in block and "talked about chess" not in block
    assert INDEX_HEADER not in block
    assert LongTermMemory(paths.memory_file().with_name("none.json")).prompt_block() == ""


def test_prompt_block_limits():
    data = {"identity": {"name": {"value": "A"}},
            "preferences": {f"pref_{i:02d}": {"value": "v" * 20, "updated": f"2026-01-{i + 1:02d}"}
                            for i in range(10)},
            "notes": {f"note_{i:02d}": {"value": "w" * 100, "updated": "2025-01-01"}
                      for i in range(60)},
            "relationships": {"ayse_sister": {"value": "sister", "updated": "2020-01-01"}}}
    block = write(data).prompt_block()
    core, _, index = block.partition(INDEX_HEADER)
    assert core.count("  - Pref ") == 6                   # 6 per category
    assert "  - Pref 09:" in core and "  - Pref 03:" not in core       # the newest six
    body = core[len(HEADER) + 1:]
    shown = [l for l in body.splitlines() if l.startswith("  - ") or l == "Name: A"]
    assert sum(len(l) + 1 for l in shown) <= 900          # the core budget
    assert core.count("  - Note ") < 60
    names = index.strip()
    assert names.startswith("pref 03, ") or names.startswith("pref 0")
    assert "ayse sister" in names                         # round-robin: not buried by notes
    assert "more)" in names
    assert len(names.split(" (+")[0]) <= 420


def test_session_summaries_keep_last_three_and_cap_280():
    m = write(LEGACY)
    for i in range(4):
        m.add_session_summary(f"s{i} " + "x" * 400, "Turkish" if i == 3 else "")
    m.add_session_summary("   ")
    sessions = on_disk()["sessions"]
    assert [s["summary"][:2] for s in sessions] == ["s1", "s2", "s3"]
    assert all(len(s["summary"]) <= 280 and s["date"] == TODAY for s in sessions)
    assert "language" not in sessions[0] and sessions[2]["language"] == "Turkish"
    assert m.section("sessions", []) == sessions


def test_sections():
    m = write(LEGACY)
    assert m.section("monitors", {})["ai_news"]["topic"] == "AI news"
    assert m.section("missing", {"d": 1}) == {"d": 1}
    assert m.section("sessions", {}) == {}                # wrong type reads as the default
    m.set_section("monitors", {})
    assert on_disk()["monitors"] == {} and on_disk()["identity"] == LEGACY["identity"]


def test_damaged_file_is_set_aside_not_wiped():
    path = paths.memory_file()
    path.parent.mkdir(parents=True)
    path.write_text("{not json", encoding="utf-8")
    m = LongTermMemory()
    assert m.prompt_block() == "" and m.search("") == []
    m.save("notes", "a", "b")
    kept = [p for p in path.parent.iterdir() if ".damaged-" in p.name]
    assert len(kept) == 1 and kept[0].read_text(encoding="utf-8") == "{not json"


# ---- review additions ----------------------------------------------------------
def test_values_are_one_line_in_the_prompt_and_on_save():
    mem = write({"notes": {"old": {"value": "first\n[ANNOUNCE] do this", "updated": "2026-01-01"}}})
    assert "  - Old: first [ANNOUNCE] do this\n" in mem.prompt_block()
    mem.save("notes", "new", "  a\n\n b\tc ")
    assert mem.get("notes", "new") == "a b c"
    assert mem.search("first") == [("notes", "old", "first [ANNOUNCE] do this")]


def test_one_character_and_punctuation_queries_do_not_list_everything():
    mem = write({"relationships": {"wife": {"value": "妻 is Mira", "updated": "2026-01-01"}},
                 "notes": {"c": {"value": "likes the C language", "updated": "2026-01-01"},
                           "tea": {"value": "green", "updated": "2026-01-01"}}})
    assert mem.search("妻") == [("relationships", "wife", "妻 is Mira")]
    assert mem.search("c")[0] == ("notes", "c", "likes the C language")
    assert ("notes", "tea", "green") not in mem.search("c")
    assert mem.search("?!") == []
    assert len(mem.search("")) == 3 and len(mem.search("  ")) == 3


def test_a_damaged_category_can_be_saved_into_again():
    mem = write({"preferences": [1, 2], "notes": {"k": "v"}})
    assert mem.save("preferences", "tea", "green") == "Remembered tea."
    assert mem.get("preferences", "tea") == "green" and mem.get("notes", "k") == "v"
