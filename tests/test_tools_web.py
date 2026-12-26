from __future__ import annotations

import datetime as dt
from urllib.parse import parse_qs, urlparse

import pytest

import alfred.tools.web as web
from alfred.bus import ShowContent
from alfred.platform.base import PlatformError
from alfred.tools import ToolError, registry

TODAY = dt.date(2026, 12, 26)


class FakeSearch:
    def __init__(self) -> None:
        self.asked: list[tuple[str, str]] = []
        self.answer = "Paris is the capital of France."
        self.items = [{"title": f"Headline {n}.", "url": f"https://n.example/{n}",
                       "source": "Wire", "snippet": "More.", "date": ""} for n in range(1, 11)]

    def web(self, query: str, *, mode: str = "search") -> str:
        self.asked.append((query, mode))
        return self.answer

    def news(self, query: str, max_results: int = 5) -> list[dict]:
        self.asked.append((query, f"news:{max_results}"))
        return self.items[:max_results]


@pytest.fixture
def search(services) -> FakeSearch:
    services.search = FakeSearch()
    return services.search


@pytest.fixture(autouse=True)
def _today(monkeypatch):
    monkeypatch.setattr(web, "_today", lambda: TODAY)


def test_schemas_match_legacy(assert_matches_legacy):
    for name in ("web_search", "news_brief", "flight_finder"):
        assert_matches_legacy(name)
    assert registry.get("news_brief").once_per_request
    assert all(len(registry.get(n).description) <= 400
               for n in ("web_search", "news_brief", "flight_finder"))


def test_web_search_answers_and_mirrors_on_screen(call_tool, search, fake_bus):
    assert call_tool("web_search", query="capital of France") == search.answer
    assert search.asked == [("capital of France", "search")]
    shown = fake_bus.last(ShowContent)
    assert shown.title == "Search: capital of France" and shown.text == search.answer


def test_web_search_modes_map_onto_search_and_news(call_tool, search):
    call_tool("web_search", query="tariffs", mode="news")
    call_tool("web_search", query="fusion", mode="research")
    call_tool("web_search", query="a Leica Q3", mode="price")
    call_tool("web_search", query="phones", items=["Pixel 9", "iPhone 16"], aspect="price")
    call_tool("web_search", query="x", mode="nonsense")
    assert search.asked[0] == ("tariffs", "news")
    assert search.asked[1][0].startswith("Comprehensive, detailed explanation of: fusion")
    assert search.asked[2][0].startswith("Current price of a Leica Q3")
    assert search.asked[3] == ("Compare Pixel 9, iPhone 16 in terms of price. Give specific "
                               "facts.", "search")
    assert search.asked[4] == ("x", "search")


def test_web_search_long_answer_is_cut_for_speech_but_shown_whole(call_tool, search, fake_bus):
    search.answer = "A sentence that is fairly long. " * 100
    out = call_tool("web_search", query="long")
    assert len(out) <= 1200 and out.endswith(".")
    assert fake_bus.last(ShowContent).text == search.answer


def test_web_search_failures_are_sentences(call_tool, search, services, fake_bus):
    search.answer = ""
    assert call_tool("web_search", query="zzz") == "I found nothing on the web for zzz."
    assert fake_bus.of(ShowContent) == []
    assert call_tool("web_search") == "Missing: query."
    services.search = None
    assert call_tool("web_search", query="x") == "Search is not available right now."


def test_news_brief_honours_count_and_topic(call_tool, search, fake_bus):
    out = call_tool("news_brief", topic="AI", count=2)
    assert out == "Headlines on AI: 1. Headline 1 (Wire). 2. Headline 2 (Wire)."
    assert search.asked == [("AI", "news:2")]
    assert "https://n.example/2" in fake_bus.last(ShowContent).text
    out = call_tool("news_brief", count=99)
    assert out.startswith("Headlines: 1.") and "10. Headline 10" in out
    assert search.asked[-1] == ("top world news today", "news:10")


def test_news_brief_without_headlines_or_service(call_tool, search, services):
    search.items = []
    assert call_tool("news_brief") == "I could not get any headlines right now."
    services.search = None
    assert call_tool("news_brief") == "Search is not available right now."


def test_flight_url_encoding():
    url = web.flights_url("São Paulo", "New York & Newark", dt.date(2027, 3, 14),
                          dt.date(2027, 3, 21), 2, "business")
    parts = urlparse(url)
    assert (parts.scheme, parts.netloc, parts.path) == ("https", "www.google.com",
                                                        "/travel/flights")
    assert " " not in url and "&" not in parts.query and "tfs=" not in url
    assert parse_qs(parts.query) == {"q": ["Flights from São Paulo to New York & Newark on "
                                           "2027-03-14 returning 2027-03-21 for 2 adults "
                                           "business class"]}
    assert web.flights_url("DXB", "LHR", dt.date(2027, 1, 2)).endswith(
        "?q=Flights+from+DXB+to+LHR+on+2027-01-02+one+way")


@pytest.mark.parametrize("text,want", [
    ("2027-03-14", dt.date(2027, 3, 14)), ("14/03/2027", dt.date(2027, 3, 14)),
    ("14 March 2027", dt.date(2027, 3, 14)), ("March 14th, 2027", dt.date(2027, 3, 14)),
    ("tomorrow", dt.date(2026, 12, 27)), ("3 Jan", dt.date(2027, 1, 3)),
    ("December 30", dt.date(2026, 12, 30)),
])
def test_parse_date(text, want):
    assert web.parse_date(text, TODAY) == want


def test_parse_date_refuses_what_it_cannot_place():
    for text in ("soonish", "29 feb", "31/02/2027"):   # no 29 February in 2026 or 2027
        with pytest.raises(ToolError):
            web.parse_date(text, TODAY)


def test_flight_finder_opens_the_search_and_summarises(call_tool, fake_platform, fake_llm,
                                                       fake_session):
    fake_llm.replies = ["Emirates and British Airways fly it in about seven hours."]
    out = call_tool("flight_finder", origin="Dubai", destination="London", date="2027-03-14",
                    return_date="21 March 2027", passengers=2, cabin="Business class", save=True)
    assert out == ("Google Flights is open for Dubai to London on Sunday 14 March 2027, "
                   "returning Sunday 21 March 2027. "
                   "Emirates and British Airways fly it in about seven hours.")
    (url,), = fake_platform.called("open_url")
    assert parse_qs(urlparse(url).query)["q"] == ["Flights from Dubai to London on 2027-03-14 "
                                                  "returning 2027-03-21 for 2 adults business "
                                                  "class"]
    assert "2027-03-14" in fake_llm.prompts[0] and "business" in fake_llm.prompts[0]
    assert fake_session.said == []                  # no speak() calls, the result is the answer


def test_flight_finder_without_llm_and_bad_input(call_tool, fake_platform, services):
    services.llm = None
    assert call_tool("flight_finder", origin="DXB", destination="LHR", date="tomorrow") == \
        "Google Flights is open for DXB to LHR on Sunday 27 December 2026."
    assert "did not understand the date" in call_tool(
        "flight_finder", origin="DXB", destination="LHR", date="soonish")
    assert call_tool("flight_finder", origin="DXB", destination="LHR", date="2020-01-01") == \
        "2020-01-01 is in the past."
    assert "before the departure" in call_tool(
        "flight_finder", origin="DXB", destination="LHR", date="2027-03-14",
        return_date="2027-03-01")
    assert len(fake_platform.called("open_url")) == 1


def test_flight_finder_browser_failure_is_a_sentence(call_tool, fake_platform):
    fake_platform.answers["open_url"] = PlatformError("I could not open the browser.")
    assert call_tool("flight_finder", origin="DXB", destination="LHR", date="tomorrow") == \
        "I could not open the browser."
