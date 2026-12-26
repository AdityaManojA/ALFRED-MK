from __future__ import annotations

import sys
from types import SimpleNamespace

from alfred import llm as llm_mod
from alfred.llm import COOLDOWN_S, LADDERS, SEARCH_BREAKER_S, Gemini, parse_json

FAST = LADDERS["fast"]


class FakeClient:
    """plan: model -> reply text, or an Exception to raise. Unplanned models answer ''."""
    def __init__(self, **plan):
        self.plan = {k.replace("_", "-"): v for k, v in plan.items()}
        self.calls: list[dict] = []
        self.models = self

    def generate_content(self, *, model, contents, config):
        self.calls.append({"model": model, "contents": contents, "config": config})
        out = self.plan.get(model, "")
        if isinstance(out, Exception):
            raise out
        return SimpleNamespace(text=out)

    def models_called(self):
        return [c["model"] for c in self.calls]


def make(clock, **plan):
    client = FakeClient(**plan)
    return Gemini(client=client, clock=clock), client


def test_first_rung_answers_with_parts_and_min_timeout(clock):
    g, client = make(clock, **{FAST[0]: " hello "})
    assert g.text("hi", parts=[(b"\xff\xd8", "image/jpeg")], timeout_s=1) == "hello"
    call = client.calls[0]
    assert call["model"] == FAST[0]
    assert call["contents"][0]["parts"] == [
        {"inline_data": {"data": b"\xff\xd8", "mime_type": "image/jpeg"}}, {"text": "hi"}]
    assert call["config"]["http_options"]["timeout"] == 10_000     # never under 10 s
    g.text("hi", timeout_s=45)
    assert client.calls[1]["config"]["http_options"]["timeout"] == 45_000


def test_ladder_falls_back_and_cools_quota_and_missing_models(clock):
    g, client = make(clock, **{FAST[0]: RuntimeError("429 RESOURCE_EXHAUSTED"),
                               FAST[1]: RuntimeError("404 model is no longer available"),
                               FAST[2]: "third"})
    assert g.text("q") == "third"
    assert client.models_called() == list(FAST)
    client.calls.clear()
    assert g.text("q") == "third"
    assert client.models_called() == [FAST[2]]          # the two cooled rungs are skipped
    clock.advance(COOLDOWN_S + 1)
    client.calls.clear()
    client.plan[FAST[0]] = "back"
    assert g.text("q") == "back"                        # cooldown over: first rung again


def test_other_errors_do_not_cool(clock):
    g, client = make(clock, **{FAST[0]: ValueError("504 deadline"), FAST[1]: "ok"})
    assert g.text("q") == "ok"
    client.calls.clear()
    g.text("q")
    assert client.models_called()[0] == FAST[0]


def test_error_code_attribute_counts_as_quota(clock):
    err = RuntimeError("quota")
    err.code = 429
    g, client = make(clock, **{FAST[0]: err, FAST[1]: "ok"})
    g.text("q")
    client.calls.clear()
    g.text("q")
    assert client.models_called() == [FAST[1]]


def test_everything_failing_returns_default_and_never_raises(clock):
    g, client = make(clock, **{m: RuntimeError("429") for m in FAST})
    assert g.text("q", default="fallback") == "fallback"
    assert g.json("q") is None
    assert len(client.calls) == 6       # all cooling: the whole ladder is still tried


def test_a_timed_out_rung_ends_the_walk(clock):
    g, client = make(clock)

    def slow(**kw):
        client.calls.append(kw)
        clock.advance(20)
        raise TimeoutError("timed out")
    client.generate_content = slow
    assert g.text("q", timeout_s=20) == ""
    assert len(client.calls) == 1


def test_smart_tier_uses_its_own_ladder(clock):
    g, client = make(clock, **{m: RuntimeError("500") for m in LADDERS["smart"]})
    g.text("q", tier="smart")
    assert client.models_called() == list(LADDERS["smart"])
    assert LADDERS["smart"][-1] == "gemini-flash-latest"


def test_json_asks_for_json_and_tolerates_fences(clock):
    g, client = make(clock, **{FAST[0]: 'Sure:\n```json\n{"a": [1, 2]}\n```'})
    assert g.json("q") == {"a": [1, 2]}
    assert client.calls[0]["config"]["response_mime_type"] == "application/json"
    assert parse_json("[1, 2]") == [1, 2]
    assert parse_json("no json here") is None
    assert parse_json("{broken") is None


def test_search_grounds_and_breaker_opens_for_15_minutes(clock):
    g, client = make(clock, **{LADDERS["search"][0]: "grounded answer"})
    assert g.search("news") == "grounded answer"
    assert client.calls[0]["config"]["tools"] == [{"google_search": {}}]

    client.plan = {m: RuntimeError("429 RESOURCE_EXHAUSTED") for m in LADDERS["search"]}
    assert g.search("news") == ""
    n = len(client.calls)
    assert g.search("news") == ""
    assert len(client.calls) == n                       # breaker open: no call at all
    clock.advance(SEARCH_BREAKER_S + 1)
    client.plan = {LADDERS["search"][0]: "again"}
    assert g.search("news") == "again"


def test_search_failure_without_quota_error_leaves_breaker_closed(clock):
    g, client = make(clock, **{m: RuntimeError("503") for m in LADDERS["search"]})
    assert g.search("x") == ""
    n = len(client.calls)
    g.search("x")
    assert len(client.calls) > n


def test_no_api_key_gives_default_without_importing_the_sdk(clock):
    before = "google.genai" in sys.modules
    assert Gemini(clock=clock).text("q", default="d") == "d"
    assert ("google.genai" in sys.modules) == before


def test_reply_whose_text_raises_is_an_empty_reply(clock):
    class Bad:
        @property
        def text(self):
            raise ValueError("no text part")
    g, client = make(clock)
    client.generate_content = lambda **kw: Bad()
    assert g.text("q", default="d") == "d"


def test_error_text_is_redacted_in_the_log(clock, caplog):
    secret = "AIza" + "x" * 30
    g, _ = make(clock, **{m: RuntimeError(f"bad key {secret}") for m in FAST})
    with caplog.at_level("WARNING"):
        g.text("q")
    assert secret not in caplog.text and "***" in caplog.text


def test_module_keeps_the_sdk_lazy():
    src = open(llm_mod.__file__, encoding="utf-8").read()
    assert not [ln for ln in src.splitlines() if ln.startswith(("import google", "from google"))]


# ---- review additions ----------------------------------------------------------
def test_parse_json_keeps_a_list_that_holds_objects():
    assert parse_json('[1, {"a": 1}]') == [1, {"a": 1}]
    assert parse_json('Here: [{"a": 1}, {"b": 2}] done') == [{"a": 1}, {"b": 2}]
    assert parse_json('{"a": [1, 2]} and a stray ]') == {"a": [1, 2]}


def test_digits_inside_another_number_are_not_a_quota_error(clock):
    g, client = make(clock, **{FAST[0]: RuntimeError("timed out after 14290 ms, id 84041"),
                               FAST[1]: "ok"})
    g.text("q")
    client.calls.clear()
    g.text("q")
    assert client.models_called()[0] == FAST[0]         # not cooled


def test_grounding_quota_does_not_cool_the_text_ladder(clock):
    g, client = make(clock, **{m: RuntimeError("429 RESOURCE_EXHAUSTED")
                               for m in LADDERS["search"]})
    assert g.search("news") == ""
    client.plan = {FAST[0]: "plain"}
    client.calls.clear()
    assert g.text("q") == "plain"
    assert client.models_called() == [FAST[0]]


def test_text_quota_also_skips_that_model_for_search(clock):
    g, client = make(clock, **{FAST[0]: RuntimeError("429"), FAST[1]: "ok"})
    g.text("q")
    client.calls.clear()
    assert g.search("news") == "ok"
    assert client.models_called() == [LADDERS["search"][1]]
