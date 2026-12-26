from __future__ import annotations

import ast
import json
from pathlib import Path

import pytest

import alfred.tools.memory as tools_memory
import alfred.tools.session as tools_session
from alfred import cache, paths, store
from alfred.memory import LongTermMemory
from alfred.tools import registry

NAMES = ("save_memory", "recall_memory", "update_daily_briefing", "go_to_sleep",
         "shutdown_alfred", "clear_chat", "undo", "queue_background_task")


@pytest.fixture
def memory(services) -> LongTermMemory:
    services.memory = LongTermMemory()
    return services.memory


def test_schemas_match_legacy(assert_matches_legacy):
    for name in NAMES:
        assert_matches_legacy(name)


def test_descriptions_are_short_and_flags_are_set():
    for name in NAMES:
        spec = registry.get(name)
        assert 20 < len(spec.description) <= 400, name
    for name in ("go_to_sleep", "shutdown_alfred", "clear_chat"):
        assert registry.get(name).once_per_request
    assert registry.get("go_to_sleep").declaration()["parameters"]["type"] == "OBJECT"
    assert registry.get("clear_chat").params == {}
    assert registry.get("update_daily_briefing").declaration()["behavior"] == "BLOCKING"


def test_tool_files_import_only_the_foundation():
    allowed = {"alfred", "alfred.cache", "alfred.store", "alfred.tools"}
    for mod in (tools_memory, tools_session):
        tree = ast.parse(Path(mod.__file__).read_text(encoding="utf-8"))
        for node in ast.walk(tree):
            if isinstance(node, ast.ImportFrom) and (node.module or "").startswith("alfred"):
                assert node.module in allowed, node.module


# ---- memory tools --------------------------------------------------------------
def test_save_memory_is_silent_and_recall_finds_it(call_tool, memory):
    assert call_tool("save_memory", category="preferences", key="favorite_food",
                     value="masala dosa") == "Remembered favorite food."
    assert call_tool.result.silent is True
    assert memory.get("preferences", "favorite_food") == "masala dosa"
    assert call_tool("recall_memory", query="food") == \
        "Stored facts matching 'food':\npreferences/favorite food: masala dosa"
    assert call_tool("recall_memory") == "Stored facts:\npreferences/favorite food: masala dosa"
    assert call_tool("recall_memory", query="car") == "Nothing is stored about 'car'."


def test_recall_with_nothing_stored(call_tool, memory):
    assert call_tool("recall_memory") == "Nothing is stored yet."


def test_save_memory_refusals_are_sentences(call_tool, memory):
    assert call_tool("save_memory", category="notes", key="k") == "Missing: value."
    assert call_tool("save_memory", category="sessions", key="k", value="v") == \
        "'sessions' is not a memory category."
    assert not paths.memory_file().exists()


def test_memory_tools_without_the_service(call_tool):
    for name, args in (("save_memory", {"category": "notes", "key": "k", "value": "v"}),
                       ("recall_memory", {}), ("update_daily_briefing", {"preferences": "x"})):
        assert call_tool(name, **args) == "Memory is not available right now."


def test_update_daily_briefing_saves_and_invalidates(call_tool, memory):
    for k in ("weather:city=Kochi", "daily_brief:x=1", "web_news:q=ai", "fx:base=AED"):
        cache.put(k, "old", 600)
    out = call_tool("update_daily_briefing", preferences="tech news", city="Thrissur",
                    topics=["AI", "cricket"])
    assert out == ("Briefing focus saved: tech news (Topics: AI, cricket). "
                   "Weather location: Thrissur.")
    assert memory.get("preferences", "briefing_preference") == "tech news (Topics: AI, cricket)"
    assert memory.get("identity", "city") == "Thrissur"
    assert [cache.get(k) for k in ("weather:city=Kochi", "daily_brief:x=1", "web_news:q=ai")] \
        == [None, None, None]
    assert cache.get("fx:base=AED") == "old"
    assert call_tool("update_daily_briefing", preferences="football") == \
        "Briefing focus saved: football."
    assert memory.get("identity", "city") == "Thrissur"       # untouched without a city
    data = json.loads(paths.memory_file().read_text(encoding="utf-8"))
    assert set(data) == {"preferences", "identity"}


# ---- session tools -------------------------------------------------------------
def test_sleep_shutdown_and_clear_chat_return_the_right_then(call_tool, fake_session):
    call_tool("go_to_sleep")
    assert call_tool.result.then == "sleep" and "sleep" in call_tool.result.text.lower()
    call_tool("clear_chat")
    assert call_tool.result.then == "clear_chat"
    call_tool("shutdown_alfred", confirmation=True)
    assert call_tool.result.then == "shutdown"
    call_tool("shutdown_alfred", confirmation="true")
    assert call_tool.result.then == "shutdown"
    assert fake_session.actions == [] and fake_session.said == []   # the session acts, not the tool


def test_shutdown_needs_explicit_confirmation(call_tool):
    assert "ignored" in call_tool("shutdown_alfred", confirmation=False)
    assert call_tool.result.then == ""
    assert call_tool("shutdown_alfred") == "Missing: confirmation."
    assert call_tool.result.then == ""


def test_results_carry_no_persona_or_instruction(call_tool):
    for name, args in (("go_to_sleep", {}), ("clear_chat", {}),
                       ("shutdown_alfred", {"confirmation": True})):
        text = call_tool(name, **args).lower()
        assert "sir" not in text.split() and "delivered" not in text and len(text) < 80


def test_undo_with_empty_stack(call_tool):
    assert call_tool("undo") == "Nothing to undo."
    assert call_tool("undo", action="list") == "Nothing to undo."


def test_undo_lists_newest_first_and_reverses(call_tool, fake_store):
    store.change("lists", {}, lambda d: d.__setitem__("to-do", [{"text": "milk", "done": False}]),
                 "add milk")
    store.change("habits", {}, lambda d: d.__setitem__("run", ["2026-12-26"]), "log a run")
    assert call_tool("undo", action="list") == "Can be undone, newest first: log a run; add milk."
    assert call_tool("undo") == "Undone: log a run"
    assert store.load("habits", {}) == {} and "to-do" in store.load("lists", {})
    assert call_tool("undo", action="Undo") == "Undone: add milk"
    assert "Unknown action" in call_tool("undo", action="redo")


def test_background_task_runs_through_the_llm(call_tool, fake_llm):
    fake_llm.replies = ["Rust is faster; Go is simpler."]
    assert call_tool("queue_background_task", task_type="comparison",
                     payload="Rust versus Go for a CLI") == "Rust is faster; Go is simpler."
    assert "comparison: Rust versus Go for a CLI" in fake_llm.prompts[0]
    spec = registry.get("queue_background_task")
    assert spec.timeout_s <= 5.0          # the dispatcher answers and reports the result late


def test_background_research_tries_grounded_search_first(call_tool, fake_llm):
    fake_llm.replies = ["", "From the model itself."]            # search empty, then text
    assert call_tool("queue_background_task", task_type="web research",
                     payload="latest Mars mission") == "From the model itself."
    assert fake_llm.prompts[0] == "web research: latest Mars mission"
    fake_llm.replies = ["Grounded answer."]
    assert call_tool("queue_background_task", task_type="research") == "Grounded answer."


def test_background_task_failures_are_sentences(call_tool, fake_llm, services):
    assert call_tool("queue_background_task", task_type="summary", payload="x") == \
        "The summary task produced no result."
    services.llm = None
    assert call_tool("queue_background_task", task_type="summary") == \
        "Llm is not available right now."


# ---- review additions ----------------------------------------------------------
def test_recall_says_when_there_is_more_than_it_shows(call_tool, memory):
    for i in range(35):
        memory.save("notes", f"fact_{i:02d}", f"value {i}")
    lines = call_tool("recall_memory", query="fact").split("\n")
    assert len(lines) == 10 and lines[-1] == "(+27 more; search with a narrower keyword)"
    lines = call_tool("recall_memory").split("\n")
    assert len(lines) == 32 and lines[-1].startswith("(+5 more")
    memory.save("notes", "solo", "x")
    assert call_tool("recall_memory", query="solo") == "Stored facts matching 'solo':\nnotes/solo: x"


def test_background_task_reports_late_through_the_real_dispatcher(services, ctx, fake_llm):
    import threading
    from alfred.api import ToolCall
    from alfred.session.dispatch import Dispatcher
    from alfred.tunables import Tunables
    gate, late = threading.Event(), threading.Event()
    got: list[tuple[str, str]] = []
    fake_llm.text = lambda prompt, **kw: (gate.wait(5), "The answer.")[1]
    spec = registry.get("queue_background_task")
    object.__setattr__(spec, "timeout_s", 0.05)
    try:
        d = Dispatcher(registry, lambda: ctx, Tunables(),
                       on_late_result=lambda n, t: (got.append((n, t)), late.set()))
        reply = d.run(ToolCall("1", "queue_background_task",
                               {"task_type": "summary", "payload": "x"}), epoch=1)
        assert reply.text.startswith("Still working on queue_background_task")
        gate.set()
        assert late.wait(5) and got == [("queue_background_task", "The answer.")]
    finally:
        object.__setattr__(spec, "timeout_s", 2.0)
