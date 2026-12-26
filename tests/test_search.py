from __future__ import annotations

import threading

from alfred.services import search as search_mod
from alfred.services.search import WebSearch


class FakeDDGS:
    def __init__(self) -> None:
        self.text_rows: list[dict] = [{"title": "Mars", "body": "The red planet.",
                                       "href": "https://www.example.org/mars"}]
        self.news_rows: list[dict] = [
            {"title": f"Headline {n}", "body": "Body", "url": f"https://news.example.com/{n}",
             "source": "Example News", "date": "2026-12-26"} for n in range(1, 9)]
        self.calls: list[tuple] = []
        self.error: Exception | None = None

    def __call__(self) -> "FakeDDGS":
        return self

    def text(self, query: str, **kw) -> list[dict]:
        self.calls.append(("text", query, kw))
        if self.error:
            raise self.error
        return self.text_rows

    def news(self, query: str, **kw) -> list[dict]:
        self.calls.append(("news", query, kw))
        if self.error:
            raise self.error
        return self.news_rows[:kw.get("max_results", 5)]


class QuotaLLM:
    def __init__(self) -> None:
        self.calls = 0
        self.error: Exception | None = RuntimeError("429 RESOURCE_EXHAUSTED")

    def search(self, query: str, **kw) -> str:
        self.calls += 1
        if self.error:
            raise self.error
        return "Grounded answer."


def test_grounding_first_and_cached(fake_llm):
    fake_llm.replies = ["Mars is the fourth planet."]
    ddg = FakeDDGS()
    s = WebSearch(fake_llm, ddgs=ddg)
    assert s.web("  What is  Mars ") == "Mars is the fourth planet."
    assert s.web("what is mars") == "Mars is the fourth planet."
    assert fake_llm.prompts == ["What is Mars"] and ddg.calls == []


def test_falls_back_to_ddgs_when_grounding_is_empty(fake_llm):
    ddg = FakeDDGS()
    out = WebSearch(fake_llm, ddgs=ddg).web("mars")
    assert out == "Mars: The red planet. (example.org)"
    assert ddg.calls[0][:2] == ("text", "mars")


def test_works_without_an_llm_and_empty_query_is_empty():
    ddg = FakeDDGS()
    s = WebSearch(None, ddgs=ddg)
    assert s.web("mars").startswith("Mars:")
    assert s.web("   ") == ""


def test_errors_are_never_cached(fake_llm):
    ddg = FakeDDGS()
    ddg.error = ConnectionError("offline")
    s = WebSearch(fake_llm, ddgs=ddg)
    assert s.web("mars") == "" and s.news("mars") == []
    ddg.error = None
    assert s.web("mars").startswith("Mars:")
    assert s.news("mars", 2)[0]["title"] == "Headline 1"
    assert len(fake_llm.prompts) == 3          # web twice, the news fallback once


def test_breaker_opens_on_429_and_closes_after_15_minutes(clock):
    llm, ddg = QuotaLLM(), FakeDDGS()
    s = WebSearch(llm, clock=clock, ddgs=ddg)
    assert s.web("one").startswith("Mars:") and llm.calls == 1 and s.quota_open()
    clock.advance(899)
    assert s.web("two").startswith("Mars:") and llm.calls == 1     # grounding skipped
    clock.advance(2)
    llm.error = None
    assert s.web("three") == "Grounded answer." and llm.calls == 2 and not s.quota_open()


def test_other_llm_errors_do_not_open_the_breaker(clock):
    llm = QuotaLLM()
    llm.error = RuntimeError("boom")
    s = WebSearch(llm, clock=clock, ddgs=FakeDDGS())
    assert s.web("one").startswith("Mars:") and not s.quota_open()


def test_news_shape_count_and_cache(fake_llm):
    ddg = FakeDDGS()
    s = WebSearch(fake_llm, ddgs=ddg)
    items = s.news("ai", 3)
    assert len(items) == 3
    assert items[0] == {"title": "Headline 1", "url": "https://news.example.com/1",
                        "source": "Example News", "snippet": "Body", "date": "2026-12-26"}
    s.news("AI", 3)
    assert len(ddg.calls) == 1 and fake_llm.prompts == []
    assert s.news("", 1) and ddg.calls[-1][1] == "world news today"


def test_news_falls_back_to_grounding_and_web_news_mode(fake_llm):
    ddg = FakeDDGS()
    ddg.news_rows = []
    fake_llm.replies = ["1. Rates held steady again\n2. A new rover lands on Mars\n\nok"]
    s = WebSearch(fake_llm, ddgs=ddg)
    assert [i["title"] for i in s.news("world", 5)] == ["Rates held steady again",
                                                        "A new rover lands on Mars"]
    assert s.web("world", mode="news") == ("Rates held steady again (Google)\n"
                                           "A new rover lands on Mars (Google)")


def test_slow_backend_is_dropped_at_the_bound(monkeypatch):
    release = threading.Event()
    ddg = FakeDDGS()
    ddg.text = lambda query, **kw: release.wait(5) and []     # type: ignore[method-assign]
    monkeypatch.setattr(search_mod, "DDG_BOUND_S", 0.02)
    try:
        assert WebSearch(None, ddgs=ddg).web("mars") == ""
    finally:
        release.set()
