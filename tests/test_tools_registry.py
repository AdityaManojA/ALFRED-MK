"""The tool registry, the golden legacy schema file and every shared fixture."""
from __future__ import annotations

import json
import sys

import conftest
import pytest

from alfred import AlfredError, cache, net, paths, proc, store, tools
from alfred.api import LinkClosed, Services, ToolCall
from alfred.bus import ShowContent, Toast
from alfred.tools import (A, B, I, N, S, Registry, ToolContext, ToolError, ToolResult, ToolSpec,
                          arg_bool, arg_int, arg_num, arg_str, choice)

GOLDEN = conftest.GOLDEN


def spec(name: str = "t", fn=lambda a, c: "ok", **kw) -> ToolSpec:
    kw.setdefault("params", {"a": S("x")})
    kw.setdefault("required", ())
    return ToolSpec(name, "d", kw.pop("params"), tuple(kw.pop("required")), fn, **kw)


def run(ctx, fn, args=None, **kw):
    r = Registry()
    r.add(spec(fn=fn, **kw))
    return r.call("t", {} if args is None else args, ctx)


# ---- registration ----
@pytest.mark.parametrize("name", ["", "1abc", "has space", "a-b", "x" * 65])
def test_bad_names_are_rejected(name):
    with pytest.raises(ValueError, match="bad tool name"):
        Registry().add(spec(name))


def test_duplicate_bad_scheduling_and_unknown_required_are_rejected():
    r = Registry()
    r.add(spec("one", scheduling="WHEN_IDLE"))
    with pytest.raises(ValueError, match="duplicate"):
        r.add(spec("one"))
    with pytest.raises(ValueError, match="bad scheduling"):
        r.add(spec("two", scheduling="LATER"))
    with pytest.raises(ValueError, match="missing parameter"):
        r.add(spec("three", required=("nope",)))
    assert r.names() == ["one"] and r.get("one").scheduling == "WHEN_IDLE" and r.get("x") is None


def test_tool_decorator_registers_and_returns_the_function(monkeypatch):
    r = Registry()
    monkeypatch.setattr(tools, "registry", r)

    @tools.tool(name="hello", description="Says hello.", params={"who": S("name")},
                required=["who"], repeat=3)
    def hello(args, ctx):
        return f"Hello {args['who']}."
    assert hello({"who": "A"}, None) == "Hello A."
    got = r.get("hello")
    assert got.fn is hello and got.required == ("who",) and got.repeat == 3


def test_declarations_filter_by_platform_and_carry_behavior():
    r = Registry()
    r.add(spec("mac_only", platforms=("darwin",)))
    r.add(spec("slow", blocking=False))
    r.add(spec("legacy_blocking", declare_behavior=True, required=("a",)))
    r.add(spec("plain"))
    by_name = {d["name"]: d for d in r.declarations("win32")}
    assert sorted(by_name) == ["legacy_blocking", "plain", "slow"]
    assert [d["name"] for d in r.declarations("darwin")][1] == "mac_only"
    assert by_name["slow"]["behavior"] == "NON_BLOCKING"
    assert by_name["legacy_blocking"]["behavior"] == "BLOCKING"
    assert by_name["plain"] == {"name": "plain", "description": "d", "parameters": {
        "type": "OBJECT", "properties": {"a": {"type": "STRING", "description": "x"}},
        "required": []}}
    assert by_name["legacy_blocking"]["parameters"]["required"] == ["a"]


def test_schema_helpers():
    assert [h("d")["type"] for h in (S, N, I, B)] == ["STRING", "NUMBER", "INTEGER", "BOOLEAN"]
    assert A("list") == {"type": "ARRAY", "items": {"type": "STRING"}, "description": "list"}
    assert A(items={"type": "NUMBER"})["items"] == {"type": "NUMBER"}


# ---- call() never raises ----
def test_call_returns_text_and_done_for_falsy(ctx):
    assert run(ctx, lambda a, c: "  Hi there.  ").text == "Hi there."
    assert run(ctx, lambda a, c: None).text == "Done."
    assert run(ctx, lambda a, c: "").text == "Done."
    assert run(ctx, lambda a, c: ToolResult("")).text == "Done."


def test_call_turns_errors_into_sentences(ctx, monkeypatch):
    def bail(a, c):
        raise AlfredError("Which file?")

    def crash(a, c):
        raise KeyError("boom")

    def silent_bail(a, c):
        raise ToolError("")
    logged = []
    monkeypatch.setattr(ctx.log, "exception", lambda *a, **k: logged.append(a))
    assert run(ctx, bail).text == "Which file?"
    assert logged == []
    assert run(ctx, silent_bail).text == "t could not do that."
    assert run(ctx, crash).text == "Tool 't' failed: 'boom'"
    assert logged and logged[0][1] == "t"


def test_call_checks_required_drops_none_and_tolerates_bad_args(ctx):
    seen = []
    kw = dict(params={"a": S(), "b": S()}, required=("a",))
    assert run(ctx, lambda a, c: seen.append(a), {"b": "x"}, **kw).text == "Missing: a."
    assert run(ctx, lambda a, c: seen.append(a), {"a": ""}, **kw).text == "Missing: a."
    assert run(ctx, lambda a, c: seen.append(a), "not a dict", **kw).text == "Missing: a."
    assert run(ctx, lambda a, c: seen.append(a), {"a": None}, **kw).text == "Missing: a."
    assert seen == []
    assert run(ctx, lambda a, c: seen.append(a), {"a": 0, "b": None, "extra": 1},
               **kw).text == "Done."
    assert seen == [{"a": 0, "extra": 1}]          # None dropped, undeclared keys passed through


def test_call_applies_the_cap_and_keeps_result_fields(ctx):
    r = Registry()
    r.add(spec("long", fn=lambda a, c: "x" * 5000))
    r.add(spec("rich", fn=lambda a, c: ToolResult("y" * 50, silent=True, quiet_s=3.0,
                                                   image=b"jpg", image_note="n", then="sleep")))
    assert len(r.call("long", {}, ctx).text) == 4000
    assert len(r.call("long", {}, ctx, cap=10).text) == 10
    full = r.call("rich", {}, ctx)
    cut = r.call("rich", {}, ctx, cap=5)
    assert full.text == "y" * 50 and cut.text == "yyyyy"
    assert (cut.silent, cut.quiet_s, cut.image, cut.image_note, cut.then) == \
        (True, 3.0, b"jpg", "n", "sleep")


def test_call_unknown_tool_and_wrong_platform(ctx):
    r = Registry()
    ran = []
    r.add(spec("elsewhere", fn=lambda a, c: ran.append(1), platforms=("no-such-os",)))
    assert r.call("nope", {}, ctx).text == "Unknown tool: nope"
    assert r.call("elsewhere", {}, ctx).text == "elsewhere is not available on this system."
    assert ran == []


# ---- discover ----
def test_discover_skips_a_broken_module(tmp_path, monkeypatch):
    pkg = tmp_path / "fakepkg_f2"
    pkg.mkdir()
    (pkg / "__init__.py").write_text("")
    (pkg / "a_good.py").write_text("LOADED = True\n")
    (pkg / "b_broken.py").write_text("raise RuntimeError('bad import')\n")
    (pkg / "c_also_good.py").write_text("LOADED = True\n")
    (pkg / "_private.py").write_text("raise RuntimeError('must not be imported')\n")
    monkeypatch.syspath_prepend(str(tmp_path))
    logged = []
    monkeypatch.setattr(tools._log, "exception", lambda *a, **k: logged.append(a))
    try:
        assert tools.discover("fakepkg_f2") == ["b_broken"]
        assert sys.modules["fakepkg_f2.a_good"].LOADED and "fakepkg_f2.c_also_good" in sys.modules
        assert "fakepkg_f2._private" not in sys.modules
        assert logged[0][1] == "b_broken"
    finally:
        for name in [m for m in sys.modules if m.startswith("fakepkg_f2")]:
            del sys.modules[name]


# ---- argument helpers ----
def test_arg_helpers():
    args = {"s": "  hi ", "n": "1,250.5", "i": "7.9", "none": None, "empty": "", "num": 3,
            "t": " Yes ", "f": "off", "one": 1}
    assert arg_str(args, "s") == "hi" and arg_str(args, "num") == "3"
    assert arg_str(args, "none", "d") == "d" and arg_str(args, "missing") == ""
    assert arg_num(args, "n") == 1250.5 and arg_num(args, "empty", 2.0) == 2.0
    assert arg_num(args, "missing", 4.0) == 4.0
    assert arg_int(args, "i") == 7 and arg_int(args, "missing", 5) == 5
    assert arg_bool(args, "t") and not arg_bool(args, "f") and arg_bool(args, "one")
    assert arg_bool(args, "missing", True) and not arg_bool(args, "missing")
    with pytest.raises(ToolError, match="'hi' is not a number."):
        arg_num({"n": "hi"}, "n")
    assert ToolError is AlfredError


def test_choice_normalises_and_rejects():
    assert choice({"action": " Sleep-Display "}, "action", ("sleep_display", "lock")) == \
        "sleep_display"
    assert choice({}, "action", ("set", "status"), "status") == "status"
    with pytest.raises(ToolError) as e:
        choice({"action": "fly"}, "action", ("set", "status"))
    assert str(e.value) == "Unknown action 'fly'. Use one of: set, status."


# ---- ToolContext ----
def test_context_say_show_toast_and_confirm(ctx, fake_bus, fake_session):
    ctx.say("Tea is ready.", key="tea")
    assert fake_session.said == [("Tea is ready.", {"key": "tea"})]
    ctx.show("Title", "Body")
    assert fake_bus.last(ShowContent) == ShowContent("Title", "Body")
    ctx.toast("Careful", "warn")
    assert fake_bus.last(Toast) == Toast("Careful", "warn")
    assert not ctx.cancel.is_set() and ctx.attached_file == "" and ctx.call_tool is None


def test_context_without_session_or_gate(fake_bus, fake_platform):
    bare = ToolContext(config=None, bus=fake_bus, services=Services(), platform=fake_platform)
    bare.say("Fallback.")
    assert fake_bus.last(Toast).text == "Fallback."
    assert bare.confirm("k", "T", "D", lambda: "ran") == \
        "I cannot do that without the on-screen confirmation."


# ---- alfred.api ----
def test_services_need_and_link_types(fake_llm):
    s = Services(llm=fake_llm)
    assert s.need("llm") is fake_llm and s.extra == {}
    with pytest.raises(AlfredError, match="^Audio out is not available right now.$"):
        s.need("audio_out")
    with pytest.raises(AlfredError, match="^Nonsense is not available right now.$"):
        s.need("nonsense")
    closed = LinkClosed("going away", 1001)
    assert (str(closed), closed.reason, closed.code) == ("going away", "going away", 1001)
    assert LinkClosed().code is None and LinkClosed().reason == ""
    call = ToolCall("1", "timer", {"action": "list"})
    with pytest.raises(AttributeError):
        call.name = "other"


# ---- golden file ----
def test_golden_has_exactly_the_84_kept_tools():
    golden = json.loads(GOLDEN.read_text(encoding="utf-8"))
    assert len(golden) == 84
    assert not {"my_plugin", "screen_capture", "shutdown_jarvis"} & set(golden)
    assert not [n for n in golden if "echo" in n or "alexa" in n]
    types = {"STRING", "NUMBER", "INTEGER", "BOOLEAN", "ARRAY", "OBJECT"}
    for name, entry in golden.items():
        assert tools._NAME.match(name)
        assert set(entry["params"].values()) <= types, name
        assert set(entry["required"]) <= set(entry["params"]), name
        assert entry["behavior"] in (None, "BLOCKING", "NON_BLOCKING"), name
        assert entry["scheduling"] in (None, *tools.SCHEDULING), name
        assert isinstance(entry["description"], str) and entry["description"], name


def test_golden_behavior_overrides_match_the_contract():
    golden = json.loads(GOLDEN.read_text(encoding="utf-8"))
    when_idle = {"ask_claude", "audio_core", "daily_brief", "gmail_manager", "market_sentry",
                 "show_image_popup", "spotify_control", "update_app_icon",
                 "update_daily_briefing", "calendar_sync", "focus_protocol"}
    non_blocking = {"ask_claude", "browser_task", "app_task", "dev_agent", "code_helper",
                    "file_processor", "flight_finder", "web_search", "meeting_notes",
                    "youtube_video"}
    assert {n for n, e in golden.items() if e["scheduling"] == "WHEN_IDLE"} == when_idle
    assert {n for n, e in golden.items() if e["behavior"] == "NON_BLOCKING"} == non_blocking
    assert {n for n, e in golden.items() if "behavior_was" in e} == non_blocking - {"ask_claude"}
    assert all(e["behavior_was"] is None for e in golden.values() if "behavior_was" in e)
    assert {n for n, e in golden.items() if e["behavior"] == "BLOCKING"} == {
        "calendar_sync", "daily_brief", "focus_protocol", "gmail_manager", "update_app_icon",
        "update_daily_briefing"}
    assert golden["convert_currency"]["params"] == {
        "amount": "NUMBER", "from_currency": "STRING", "to_currencies": "ARRAY"}
    assert golden["sentry_focus"]["params"]["lock_tab"] == "BOOLEAN"     # the main.py declaration


def test_assert_matches_legacy_passes_and_fails(assert_matches_legacy, monkeypatch):
    r = Registry()
    monkeypatch.setattr(conftest, "registry", r)
    r.add(spec("convert_currency", required=("from_currency", "to_currencies"), params={
        "amount": N(), "from_currency": S(), "to_currencies": A()}))
    r.add(spec("web_search", blocking=False, required=("query",), params={
        "query": S(), "mode": S(), "items": A(), "aspect": S()}))
    r.add(spec("daily_brief", scheduling="WHEN_IDLE", declare_behavior=True, params={
        k: B() for k in ("include_email", "include_weather", "include_reminders",
                         "include_system")} | {"city": S()}))
    r.add(spec("budgets", required=("action",), params={"action": S(), "category": S()}))
    for name in ("convert_currency", "web_search", "daily_brief"):
        assert_matches_legacy(name)
    with pytest.raises(AssertionError, match="parameters differ"):
        assert_matches_legacy("budgets")
    with pytest.raises(AssertionError, match="not registered"):
        assert_matches_legacy("lists")
    cards = {"action": S(), "deck": S(), "question": S(), "correct": B()}
    r.add(spec("flashcards", required=("action",), params=cards | {"cards": A()}))
    with pytest.raises(AssertionError, match="items of cards"):
        assert_matches_legacy("flashcards")                    # legacy items are objects
    r._specs.pop("flashcards")
    r.add(spec("flashcards", required=("action",), params=cards | {"cards": A("add", {
        "type": "OBJECT", "required": ["question", "answer"], "properties": {
            "question": S("front"), "answer": {"type": "STRING"}}})}))
    assert_matches_legacy("flashcards")                        # descriptions are ignored


# ---- every conftest fixture ----
def test_isolation_points_paths_at_the_temp_tree(tmp_paths):
    assert paths.code_root() == tmp_paths / "code"
    assert paths.data_root() == tmp_paths / "data"
    assert paths.home_root() == tmp_paths / "home"


def test_isolation_gives_file_tools_a_temp_os_home(tmp_paths):
    from pathlib import Path

    from alfred import guard
    assert Path.home() == tmp_paths / "user"                  # never the real home
    target = guard.check_write("desktop/note.txt")
    assert target == (tmp_paths / "user").resolve() / "Desktop" / "note.txt"
    with pytest.raises(AlfredError, match="not allowed to write"):
        guard.check_write(paths.memory_file())                # outside the home, and user data
    with pytest.raises(AlfredError, match="not allowed to open"):
        guard.check_read(paths.config_file())


def test_fake_proc_plans_and_refuses_unplanned(fake_proc):
    fake_proc.on("git", code=2, err="no")
    fake_proc.on("git", "status", out="clean")        # the latest matching plan wins
    assert proc.run(["git", "status", "-s"]).out == "clean"
    assert proc.run(["git", "push"]).code == 2
    with pytest.raises(AssertionError, match="unplanned process"):
        proc.run(["rm", "-rf", "x"])
    assert fake_proc.unplanned == ["process ['rm', '-rf', 'x']"]
    fake_proc.unplanned.clear()                        # or the teardown check fails this test
    assert proc.which("ffmpeg") == "ffmpeg"            # deterministic: never the real PATH
    fake_proc.missing.add("ffmpeg")
    assert proc.which("ffmpeg") is None
    assert proc.spawn(["open", "a.txt"]) == 4242 and fake_proc.spawned == [["open", "a.txt"]]
    assert fake_proc.calls[0] == ["git", "status", "-s"]
    assert fake_proc.kw[0]["timeout"] == 10.0          # run() keywords, same order as calls
    fake_proc.strict = False
    assert proc.run(["whatever"]).code == 127


def test_fake_http_plans_and_refuses_unplanned(fake_http):
    fake_http.on("api.example.com/v1", json={"ok": True})
    fake_http.on("example.com/text", text="hello")
    fake_http.on("example.com/down", status=503)
    fake_http.on("example.com/gone", error=OSError("no route"))
    assert net.get_json("https://api.example.com/v1/x") == {"ok": True}
    assert net.get_text("https://example.com/text") == "hello"
    with pytest.raises(net.NetError, match="example.com"):
        net.get_json("https://example.com/down")
    with pytest.raises(net.NetError, match="example.com"):
        net.get_text("https://example.com/gone")
    with pytest.raises(AssertionError, match="unplanned request"):
        net.get_text("https://other.test/")
    assert fake_http.unplanned == ["request GET https://other.test/"]
    fake_http.unplanned.clear()
    assert fake_http.calls[0][:2] == ("GET", "https://api.example.com/v1/x")


def test_fake_store_keeps_everything_in_memory(fake_store, tmp_paths):
    assert store.load("lists", {}) == {}
    store.change("lists", {}, lambda d: d.__setitem__("shop", ["milk"]), "shopping list")
    assert store.load("lists", {}) == {"shop": ["milk"]}
    assert fake_store.writes == 1 and list(fake_store.files) == [paths.store_file("lists")]
    assert not paths.store_file("lists").exists()
    store.undo()
    assert store.load("lists", {}) == {}


def test_fake_bus_clock_llm_session(fake_bus, clock, fake_llm, fake_session, services):
    seen = []
    fake_bus.subscribe(Toast, seen.append)
    fake_bus.publish(Toast("a"))
    assert seen == fake_bus.of(Toast) == [Toast("a")] and fake_bus.of(ShowContent) == []
    with pytest.raises(AssertionError, match="no ShowContent"):
        fake_bus.last(ShowContent)
    assert clock() == 1000.0 and clock.advance(2.5) == 1002.5 == clock()
    fake_llm.replies = ["one", {"k": 1}]
    fake_llm.default = "later"
    assert fake_llm.text("p1") == "one" and fake_llm.json("p2") == {"k": 1}
    assert fake_llm.text("p3") == "later" and fake_llm.search("q") == "later"
    assert fake_llm.prompts == ["p1", "p2", "p3", "q"]
    fake_session.say("hi", key="k")
    fake_session.send_user_text("typed")
    fake_session.send_image(b"", "[IMAGE SOURCE: WEBCAM]")
    fake_session.sleep("asked")
    assert fake_session.said == [("hi", {"key": "k"})]
    assert fake_session.actions == ["user:typed", "image:[IMAGE SOURCE: WEBCAM]", "sleep"]
    assert fake_session.state() == "idle" and fake_session.is_awake()
    assert not fake_session.is_busy() and fake_session.seconds_since_user() == 999.0
    assert services.session is fake_session and services.llm is fake_llm


def test_call_tool_fixture_uses_the_global_registry(call_tool, monkeypatch, fake_platform):
    r = Registry()
    monkeypatch.setattr(conftest, "registry", r)
    r.add(spec("vol", fn=lambda a, c: ToolResult(f"Volume {c.platform.get_volume()}.",
                                                silent=True)))
    assert call_tool("vol") == "Volume 50."
    assert call_tool.result.silent and fake_platform.called("get_volume") == [()]
    assert cache.get("anything") is None
