from __future__ import annotations

import re

import pytest

from alfred import AlfredError, paths, store
from alfred.services.market import CHECK_S, MAX_WATCHES, MarketService, normalize


class Handle:
    def __init__(self, when, fn):
        self.when, self.fn, self.dead = when, fn, False

    def cancel(self):
        self.dead = True


class FakeLoop:
    """call_at against a FakeClock; everything 'threadsafe' runs inline."""
    def __init__(self, clock):
        self.clock, self.handles = clock, []

    def time(self):
        return self.clock()

    def call_at(self, when, fn):
        self.handles.append(Handle(when, fn))
        return self.handles[-1]

    def call_soon_threadsafe(self, fn, *args):
        fn(*args)

    def run_in_executor(self, executor, fn, *args):
        fn(*args)

    def armed(self):
        return [h for h in self.handles if not h.dead]

    def tick(self):
        """Fire the one armed timer at its due time."""
        (h,) = self.armed()
        h.dead = True
        self.clock.now = h.when
        h.fn()


def chart(price, prev=100.0, currency="USD", name="NVIDIA Corporation"):
    return {"chart": {"result": [{"meta": {"regularMarketPrice": price, "currency": currency,
                                           "chartPreviousClose": prev, "shortName": name}}]}}


@pytest.fixture
def loop(clock):
    return FakeLoop(clock)


@pytest.fixture
def market(fake_store, fake_session, loop):
    m = MarketService(session=fake_session)
    m.start(loop)
    return m


def price(fake_http, value, prev=100.0):
    """A new price for NVDA, past the 60 s quote cache."""
    from alfred import cache
    cache.clear()
    fake_http.on("finance/chart/NVDA", json=chart(value, prev))


def test_normalize_aliases():
    names = ("s&p 500", "Nasdaq", "bitcoin", "btc", " nvda ", "RELIANCE.NS")
    assert [normalize(s) for s in names] == [
        "^GSPC", "^IXIC", "BTC-USD", "BTC-USD", "NVDA", "RELIANCE.NS"]
    assert normalize("") == "" and normalize("../etc/passwd") == ""


def test_quote_parses_and_caches(fake_http):
    fake_http.on("finance/chart/NVDA", json=chart(131.5, 125.0))
    m = MarketService()
    assert m.quote("nvidia") == {"symbol": "NVDA", "display_name": "NVIDIA Corporation",
                                 "price": 131.5, "change_pct": 5.2, "currency": "USD"}
    m.quote("NVDA")
    assert len(fake_http.calls) == 1
    assert fake_http.calls[0][2]["params"] == {"interval": "1d", "range": "1d"}


def test_index_quote_has_a_name_and_no_currency(fake_http):
    fake_http.on("finance/chart/%5EGSPC", json=chart(5123.4, 5100.0, name="S&P 500 INDEX"))
    q = MarketService().quote("S&P 500")
    assert (q["symbol"], q["display_name"], q["currency"]) == ("^GSPC", "S&P 500", "")


def test_quote_in_another_currency_keeps_it(fake_http):
    fake_http.on("finance/chart/RELIANCE.NS", json=chart(2900.0, currency="INR"))
    assert MarketService().quote("reliance.ns")["currency"] == "INR"


def test_quote_outage_and_rubbish_give_none(fake_http):
    m = MarketService()
    fake_http.on("finance/chart/NVDA", error=ConnectionError())
    assert m.quote("NVDA") is None
    fake_http.on("finance/chart/NVDA", status=429)
    assert m.quote("NVDA") is None
    fake_http.on("finance/chart/NOPE", status=404)
    assert m.quote("NOPE") is None
    fake_http.on("finance/chart/ODD", json={"chart": {"result": None}})
    assert m.quote("ODD") is None
    assert m.quote("not a symbol!") is None and len(fake_http.calls) == 4


def test_no_timer_with_an_empty_watchlist(market, loop):
    assert loop.armed() == []
    market.add_watch("NVDA", "threshold_above", 140)
    assert [h.when for h in loop.armed()] == [loop.time() + CHECK_S]
    market.add_watch("TSLA", "pct_delta", 5)
    assert len(loop.armed()) == 1                      # still one timer
    market.remove_watch("nvda")
    assert len(loop.armed()) == 1
    assert market.remove_watch("TSLA") == 1 and market.remove_watch("TSLA") == 0
    assert loop.armed() == []


def test_watch_shape_and_file(market, fake_store):
    w = market.add_watch("nvidia", "threshold_above", 140, "NVIDIA")
    assert re.fullmatch(r"mkt_[0-9a-f]{8}", w["watch_id"])
    assert set(w) == {"watch_id", "symbol", "rule_type", "threshold_value", "created_at",
                      "active", "display_name"}
    assert (w["symbol"], w["threshold_value"], w["active"]) == ("NVDA", 140.0, True)
    assert fake_store.files[paths.data_file("watchlist.json")] == [w]
    market.add_watch("NVDA", "threshold_above", 150)   # same rule replaces, does not pile up
    assert [x["threshold_value"] for x in market.watches()] == [150.0]
    assert store.undo().startswith("Undone: watch on")
    assert market.watches() == [w]


def test_legacy_watchlist_loads_unchanged(fake_store, fake_session, loop):
    old = [{"watch_id": "mkt_1a2b3c4d", "symbol": "NVDA", "rule_type": "threshold_above",
            "threshold_value": 140.0, "created_at": "2026-11-03T10:00:00", "active": True,
            "display_name": "NVIDIA"},
           {"watch_id": "mkt_deadbeef", "symbol": "TSLA", "rule_type": "pct_delta",
            "threshold_value": 5.0, "created_at": "2026-11-03T10:00:00", "active": False,
            "display_name": "Tesla"}]
    fake_store.files[paths.data_file("watchlist.json")] = old
    m = MarketService(session=fake_session)
    m.start(loop)
    assert m.watches() == old[:1] and len(loop.armed()) == 1
    assert m.remove_watch("mkt_1a2b3c4d") == 1 and loop.armed() == []
    assert fake_store.files[paths.data_file("watchlist.json")] == old[1:]


def test_watch_cap(market):
    for i in range(MAX_WATCHES):
        market.add_watch(f"SYM{i}", "pct_delta", 5)
    with pytest.raises(AlfredError, match="full at 15"):
        market.add_watch("ONEMORE", "pct_delta", 5)
    market.add_watch("SYM3", "pct_delta", 7)           # replacing is still allowed
    assert len(market.watches()) == MAX_WATCHES
    with pytest.raises(AlfredError):
        market.add_watch("NVDA", "status_change", 1)


def test_threshold_fires_once_per_crossing(market, loop, fake_http, fake_session):
    w = market.add_watch("NVDA", "threshold_above", 140, "NVIDIA")
    for value in (130, 141, 145, 139.8):               # 139.8 is inside the 0.5% band
        price(fake_http, value)
        loop.tick()
    assert fake_session.said == [
        ("NVIDIA has risen above 140.00 USD. It is at 141.00 USD.",
         {"key": f"market_{w['watch_id']}"})]
    for value in (138, 142):                           # back under, then a second crossing
        price(fake_http, value)
        loop.tick()
    assert len(fake_session.said) == 2 and "$" not in fake_session.said[1][0]
    assert len(loop.armed()) == 1


def test_threshold_below(market, loop, fake_http, fake_session):
    market.add_watch("NVDA", "threshold_below", 120, "NVIDIA")
    for value in (125, 119, 118):
        price(fake_http, value)
        loop.tick()
    assert [t for t, _ in fake_session.said] == [
        "NVIDIA has fallen below 120.00 USD. It is at 119.00 USD."]


def test_percentage_rule_fires_once_per_crossing(market, loop, fake_http, fake_session):
    market.add_watch("NVDA", "pct_delta", 5, "NVIDIA")
    for value in (103, 94, 93, 96, 99, 106):           # prev close 100
        price(fake_http, value)
        loop.tick()
    assert [t for t, _ in fake_session.said] == [
        "NVIDIA is down 6.0% today, at 94.00 USD.", "NVIDIA is up 6.0% today, at 106.00 USD."]


def test_outage_during_a_check_keeps_polling(market, loop, fake_http, fake_session):
    market.add_watch("NVDA", "threshold_above", 140)
    market.add_watch("TSLA", "threshold_above", 300)
    fake_http.on("finance/chart/", error=TimeoutError())
    loop.tick()
    assert fake_session.said == [] and len(fake_http.calls) == 1   # stopped at the first failure
    assert len(loop.armed()) == 1


def test_stop_cancels_the_timer(market, loop):
    market.add_watch("NVDA", "pct_delta", 5)
    market.stop()
    assert loop.armed() == []
