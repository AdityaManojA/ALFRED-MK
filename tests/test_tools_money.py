from __future__ import annotations

import datetime as dt

import alfred.tools.money  # noqa: F401  (registers the tools)
from alfred import store
from alfred.bus import ShowContent

FX = {"result": "success", "time_last_update_utc": "Sat, 26 Dec 2026 00:02:31 +0000",
      "rates": {"INR": 22.7, "USD": 0.27}}


def test_schemas_match_legacy(assert_matches_legacy):
    for name in ("convert_currency", "budgets"):
        assert_matches_legacy(name)


def test_convert_currency_formats_and_caches(call_tool, fake_http):
    fake_http.on("open.er-api.com/v6/latest/AED", json=FX)
    out = call_tool("convert_currency", amount=200, from_currency="aed",
                    to_currencies=["INR", "usd"])
    assert out.startswith("200.00 AED = 4,540.00 INR, 54.00 USD (mid-market rate of Sat, 26 Dec 2026")
    call_tool("convert_currency", from_currency="AED", to_currencies="INR")
    assert len(fake_http.calls) == 1            # second answer came from the cache


def test_convert_currency_rejects_bad_code_without_network(call_tool, fake_http):
    assert "three-letter" in call_tool("convert_currency", from_currency="rupees",
                                       to_currencies=["USD"])
    assert fake_http.calls == []


def test_convert_currency_reports_outage_as_a_sentence(call_tool, fake_http):
    fake_http.on("open.er-api.com", status=503)
    assert "open.er-api.com" in call_tool("convert_currency", from_currency="AED",
                                          to_currencies=["INR"])


def test_budget_set_status_remove_and_undo(call_tool, fake_store, fake_bus):
    today = dt.date.today().isoformat()
    store.change("expenses", [], lambda d: d.append(
        {"date": today, "amount": 4200.0, "category": "food", "note": "", "currency": "INR"}))
    assert call_tool("budgets", action="set", category="Food", amount=6000) == \
        "Budget for food set to 6,000.00 INR a month."
    assert call_tool("budgets", action="status") == \
        "food: 4,200.00 of 6,000.00 INR, 1,800.00 left"
    assert fake_bus.last(ShowContent).title == "Budgets"
    assert call_tool("budgets", action="remove", category="food") == "Removed the food budget."
    store.undo()
    assert "food" in store.load("budgets", {})


def test_budget_needs_an_amount(call_tool, fake_store):
    assert call_tool("budgets", action="set", category="food") == \
        "What should the monthly limit be?"


# ---- the rest of the package ---------------------------------------------------
import pytest  # noqa: E402

from alfred.tools.money import next_due, totals  # noqa: E402

TODAY = dt.date.today()


def _expense(amount, category="food", currency="INR", date=None):
    return {"date": (date or TODAY).isoformat(), "amount": float(amount), "category": category,
            "note": "", "currency": currency}


def test_all_six_schemas_match_legacy(assert_matches_legacy):
    for name in ("expenses", "budgets", "subscriptions", "loans", "convert_currency",
                 "market_sentry"):
        assert_matches_legacy(name)


def test_expense_add_defaults_currency_and_undo(call_tool, fake_store):
    assert call_tool("expenses", action="add", amount="1,350", category="Food",
                     currency="inr") == \
        "Logged 1,350.00 INR for food. This month so far: 1,350.00 INR."
    assert call_tool("expenses", action="add", amount=50, note="bus").startswith(
        "Logged 50.00 INR for other. This month so far: 1,400.00 INR.")
    assert store.load("expenses", [])[-1] == {
        "date": TODAY.isoformat(), "amount": 50.0, "category": "other", "note": "bus",
        "currency": "INR"}
    assert store.undo() == "Undone: expense of 50"
    assert len(store.load("expenses", [])) == 1
    assert call_tool("expenses", action="remove_last") == "Removed 1,350.00 for food."
    assert call_tool("expenses", action="remove_last") == "There is nothing to remove."


def test_expense_rejects_bad_input(call_tool, fake_store):
    assert call_tool("expenses", action="add") == "How much was it?"
    assert call_tool("expenses", action="add", amount="lots") == "'lots' is not a number."
    assert "YYYY-MM-DD" in call_tool("expenses", action="add", amount=5, date="yesterday")
    assert "period" in call_tool("expenses", action="summary", period="decade")
    assert call_tool("expenses", action="burn").startswith("Unknown action")
    assert store.load("expenses", []) == []


def test_expense_totals_by_period_category_and_currency(call_tool, fake_store, fake_bus):
    last_year = TODAY.replace(year=TODAY.year - 1, day=1)
    store.change("expenses", [], lambda d: d.extend([
        _expense(300), _expense(200), _expense(40, "fuel", "USD"),
        _expense(999, date=last_year), _expense(77, date=TODAY + dt.timedelta(days=3))]))
    assert totals("month")[0] == {"INR": 500.0, "USD": 40.0}
    assert totals("month", "fuel") == ({"USD": 40.0}, {("fuel", "USD"): 40.0}, 1)
    assert totals("all")[0]["INR"] == 1499.0            # the future entry is not counted
    out = call_tool("expenses", action="summary")
    assert out == ("Spent this month: 500.00 INR and 40.00 USD over 3 entries.\n"
                   "food: 500.00 INR\nfuel: 40.00 USD")
    assert fake_bus.last(ShowContent).title == "Expenses"
    assert call_tool("expenses", action="total", period="all", category="food").startswith(
        "Spent in all: 1,499.00 INR over 3 entries.")
    assert call_tool("expenses", action="summary", period="today", category="rent") == \
        "Nothing logged today for rent."


def test_budget_warning_at_80_percent(call_tool, fake_store):
    call_tool("expenses", action="add", amount=1000, category="food", currency="INR")
    call_tool("budgets", action="set", category="food", amount=5000)
    assert "Budget watch" not in call_tool("expenses", action="add", amount=2999, category="food")
    out = call_tool("expenses", action="add", amount=1, category="food")
    assert out.endswith("Budget watch: food: 4,000.00 of 5,000.00 INR, 1,000.00 left.")


@pytest.mark.parametrize("first, every, today, want", [
    ("2026-01-31", "month", "2026-02-01", "2026-02-28"),     # month end is clamped
    ("2024-01-31", "month", "2024-02-10", "2024-02-29"),     # leap year
    ("2026-01-31", "month", "2026-03-01", "2026-03-31"),     # and the 31st comes back
    ("2026-01-05", "month", "2026-03-05", "2026-03-05"),     # due today counts
    ("2026-01-05", "week", "2026-01-13", "2026-01-19"),
    ("2026-01-05", "week", "2026-01-12", "2026-01-12"),
    ("2025-11-30", "quarter", "2026-01-15", "2026-02-28"),
    ("2024-02-29", "year", "2025-01-01", "2025-02-28"),
    ("2026-06-10", "year", "2026-06-11", "2027-06-10"),
    ("2027-03-01", "month", "2026-12-26", "2027-03-01"),     # first payment still ahead
])
def test_next_due(first, every, today, want):
    f = dt.date.fromisoformat
    assert next_due(f(first), every, f(today)) == f(want)


def test_subscriptions_add_list_remove_undo(call_tool, fake_store, fake_bus):
    soon = (TODAY + dt.timedelta(days=2)).isoformat()
    later = (TODAY + dt.timedelta(days=9)).isoformat()
    assert call_tool("subscriptions", action="add", title="Netflix", amount=600,
                     currency="inr", next_payment=later).startswith(
        "Noted: netflix, 600.00 every month, next on ")
    call_tool("subscriptions", action="add", title="insurance", amount=12000, every="year",
              next_payment=soon)
    assert store.load("subscriptions", {})["insurance"] == {
        "amount": 12000.0, "every": "year", "first": soon, "currency": "INR"}
    lines = call_tool("subscriptions", action="list").split("\n")
    assert lines[0] == "About 1,600.00 INR a month, 19,200.00 INR a year."
    assert "insurance 12,000.00 INR, every year" in lines[1] and "netflix" in lines[2]
    assert fake_bus.last(ShowContent).title == "Regular payments"
    assert call_tool("subscriptions", action="remove", title="NETFLIX") == \
        "Removed netflix from the list. This does not cancel it with the company."
    assert call_tool("subscriptions", action="remove", title="netflix") == \
        "I have no payment called 'netflix'."
    assert store.undo() == "Undone: remove payment netflix"
    assert "netflix" in store.load("subscriptions", {})


def test_subscriptions_need_all_three_facts(call_tool, fake_store):
    need = "I need what it is, how much, and when the next payment is."
    assert call_tool("subscriptions", action="add", title="gym", amount=900) == need
    assert call_tool("subscriptions", action="add", title="gym", amount=900, every="day",
                     next_payment="2027-01-01").startswith("It can be paid every week")
    assert "YYYY-MM-DD" in call_tool("subscriptions", action="add", title="gym", amount=900,
                                     next_payment="the fifth")
    assert call_tool("subscriptions", action="list").startswith("No regular payments yet.")


def test_loans_net_per_person_and_settle(call_tool, fake_store, fake_bus):
    assert call_tool("loans", action="they_owe", person="rahul", amount=500, currency="inr") == \
        "Noted. Rahul owes you 500.00 INR now."
    assert call_tool("loans", action="i_owe", person="Rahul", amount=200) == \
        "Noted. Rahul owes you 300.00 INR now."
    assert call_tool("loans", action="i_owe", person="priya", amount=80, note="dinner") == \
        "Noted. You owe Priya 80.00 INR now."
    assert call_tool("loans", action="list") == "Rahul owes you 300.00 INR\nYou owe Priya 80.00 INR"
    assert fake_bus.last(ShowContent).title == "Money owed"
    assert call_tool("loans", action="list", person="rahul") == "Rahul owes you 300.00 INR"
    assert call_tool("loans", action="settle", person="rahul", amount=900) == \
        "That is more than what is open: Rahul owes you 300.00 INR."
    assert call_tool("loans", action="settle", person="rahul", amount=100) == \
        "Noted. Rahul owes you 200.00 INR now."
    assert call_tool("loans", action="settle", person="priya") == "Noted. You and Priya are even."
    assert store.undo() == "Undone: loan with Priya"
    assert call_tool("loans", action="list", person="priya") == "You owe Priya 80.00 INR"
    assert store.load("loans", [])[2] == {"date": TODAY.isoformat(), "person": "Priya",
                                          "currency": "INR", "amount": -80.0, "note": "dinner"}


def test_loans_refusals_write_nothing(call_tool, fake_store):
    assert call_tool("loans", action="they_owe", amount=5) == "With whom?"
    assert call_tool("loans", action="they_owe", person="Sam") == "How much?"
    assert call_tool("loans", action="settle", person="Sam") == "Nothing is open with Sam."
    assert call_tool("loans", action="list") == "Nobody owes anybody anything."
    call_tool("loans", action="they_owe", person="Sam", amount=5, currency="USD")
    call_tool("loans", action="they_owe", person="Sam", amount=5, currency="EUR")
    assert call_tool("loans", action="settle", person="Sam") == "Which currency?"
    assert len(store.load("loans", [])) == 2 and len(store.undo_labels()) == 2


def test_existing_files_load_unchanged(call_tool, fake_store, tmp_paths):
    """The shapes the legacy app wrote are read as they are and never rewritten."""
    from alfred import paths
    old = {
        "expenses": [_expense(4200)],
        "budgets": {"food": {"amount": 6000.0, "currency": "INR"}},
        "subscriptions": {"rent": {"amount": 20000.0, "every": "month", "first": "2024-01-31",
                                   "currency": "INR"}},
        "loans": [{"date": "2026-11-02", "person": "Rahul", "currency": "INR", "amount": 500.0,
                   "note": ""}],
    }
    for name, data in old.items():
        fake_store.files[paths.store_file(name)] = data
    assert call_tool("budgets", action="status") == "food: 4,200.00 of 6,000.00 INR, 1,800.00 left"
    assert call_tool("expenses", action="summary").startswith("Spent this month: 4,200.00 INR")
    assert call_tool("subscriptions", action="list").startswith(
        "About 20,000.00 INR a month, 240,000.00 INR a year.")
    assert call_tool("loans", action="list") == "Rahul owes you 500.00 INR"
    assert fake_store.writes == 0
    assert {n: fake_store.files[paths.store_file(n)] for n in old} == old


# ---- market_sentry (the service itself is tested in test_market.py) ---------------
class FakeMarket:
    def __init__(self):
        self.quotes = {"NVDA": {"symbol": "NVDA", "display_name": "NVIDIA", "price": 130.0,
                                "change_pct": 1.24, "currency": "USD"},
                       "^GSPC": {"symbol": "^GSPC", "display_name": "S&P 500", "price": 5123.4,
                                 "change_pct": -0.41, "currency": ""}}
        self.list, self.added, self.removed = [], [], []

    def quote(self, symbol):
        return self.quotes.get(symbol.upper())

    def watches(self):
        return list(self.list)

    def add_watch(self, symbol, rule_type, value, display_name=""):
        w = {"watch_id": "mkt_0000beef", "symbol": symbol, "rule_type": rule_type,
             "threshold_value": value, "active": True, "display_name": display_name}
        self.added.append(w)
        self.list.append(w)
        return w

    def remove_watch(self, symbol):
        self.removed.append(symbol)
        return 1 if symbol.upper() == "NVDA" else 0


@pytest.fixture
def market(services):
    services.market = FakeMarket()
    return services.market


def test_market_needs_the_service(call_tool):
    assert call_tool("market_sentry") == "Market is not available right now."


def test_market_summary_and_quote(call_tool, market):
    assert call_tool("market_sentry") == "Markets today: S&P 500 is down 0.4% at 5,123.40."
    assert call_tool("market_sentry", action="check", symbol="nvda") == \
        "NVIDIA is up 1.2% at 130.00 USD today."
    assert "$" not in call_tool("market_sentry", action="quote", symbol="NVDA")
    assert call_tool("market_sentry", action="quote") == "Which stock or asset?"


def test_market_outage_is_a_sentence(call_tool, market):
    market.quotes.clear()
    assert call_tool("market_sentry", action="summary") == \
        "I could not get market prices right now."
    assert call_tool("market_sentry", action="quote", symbol="NVDA") == \
        "I could not get a price for NVDA right now."
    # No live price, no watch: the side of the line would be a guess.
    assert "could not" in call_tool("market_sentry", action="watch", symbol="NVDA", threshold=140)
    assert market.added == []


def test_market_watch_picks_the_rule(call_tool, market, fake_bus):
    assert call_tool("market_sentry", action="watch", symbol="NVDA", threshold=140) == \
        "Watching NVIDIA: I will tell you once when it goes above 140.00. It is at 130.00 USD."
    call_tool("market_sentry", action="alert", symbol="NVDA", threshold=120)
    call_tool("market_sentry", action="watch", symbol="NVDA", pct_delta=-3)
    call_tool("market_sentry", action="watch", symbol="NVDA")
    assert [(w["rule_type"], w["threshold_value"]) for w in market.added] == [
        ("threshold_above", 140.0), ("threshold_below", 120.0), ("pct_delta", 3.0),
        ("pct_delta", 5.0)]
    lines = call_tool("market_sentry", action="list").split("\n")
    assert lines[0] == "NVIDIA: alert when it goes above 140.00, now 130.00 USD"
    assert lines[2] == "NVIDIA: alert when it moves 3% in a day, now 130.00 USD"
    assert fake_bus.last(ShowContent).title == "Watchlist"


def test_market_unwatch_and_empty_list(call_tool, market):
    assert call_tool("market_sentry", action="list") == "Nothing is on the watchlist."
    assert call_tool("market_sentry", action="unwatch", symbol="NVDA") == "Stopped watching NVDA."
    assert call_tool("market_sentry", action="remove", symbol="TSLA") == \
        "TSLA is not on the watchlist."
