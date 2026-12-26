"""Money tools: expenses, budgets, subscriptions, loans, currency, markets."""
from __future__ import annotations

import datetime as dt

from alfred import cache, net, store
from alfred.tools import A, N, S, ToolContext, ToolError, arg_num, arg_str, choice, tool


def _code(value: object) -> str:
    code = str(value).strip().upper()
    if len(code) != 3 or not code.isascii() or not code.isalpha():
        raise ToolError(f"'{value}' is not a three-letter currency code.")
    return code


def _rates(base: str) -> dict:
    k = cache.key("fx", base=base)
    data = cache.get(k)
    if data is None:
        data = net.get_json(f"https://open.er-api.com/v6/latest/{base}", timeout=8)
        if not isinstance(data, dict) or data.get("result") != "success":
            raise ToolError(f"I could not get exchange rates for {base}.")
        cache.put(k, data, 3600)
    return data


@tool(
    name="convert_currency",
    description="Converts money between currencies at today's mid-market rate: "
                "'what is 200 dirhams in rupees'. Never estimate a rate yourself.",
    params={
        "amount": N("Default 1."),
        "from_currency": S("ISO code, e.g. AED."),
        "to_currencies": A("ISO codes, e.g. ['INR']."),
    },
    required=["from_currency", "to_currencies"],
)
def convert_currency(args: dict, ctx: ToolContext) -> str:
    base = _code(arg_str(args, "from_currency"))
    raw = args.get("to_currencies") or []
    targets = [_code(t) for t in (raw.split(",") if isinstance(raw, str) else raw)
               if str(t).strip()]
    if not targets:
        raise ToolError("Which currency should I convert to?")
    amount = arg_num(args, "amount", 1.0)
    data = _rates(base)
    rates = data.get("rates", {})
    known = [f"{amount * rates[t]:,.2f} {t}" for t in targets if t in rates]
    unknown = [t for t in targets if t not in rates]
    if not known:
        return f"I have no rate for {', '.join(unknown)}."
    day = str(data.get("time_last_update_utc", ""))[:16].strip() or "today"
    text = (f"{amount:,.2f} {base} = {', '.join(known)} "
            f"(mid-market rate of {day}; banks and cards charge a little more)")
    return text + (f". No rate for {', '.join(unknown)}." if unknown else "")


def _spent(category: str, currency: str) -> float:
    month = dt.date.today().strftime("%Y-%m")
    return sum(
        float(e.get("amount", 0))
        for e in store.load("expenses", [])
        if str(e.get("date", "")).startswith(month)
        and (category == "overall" or e.get("category") == category)
        and (not currency or e.get("currency", "") in ("", currency))
    )


def _budget_line(category: str, b: dict) -> tuple[float, str]:
    limit, cur = float(b["amount"]), b.get("currency", "")
    spent = _spent(category, cur)
    left = limit - spent
    tail = f"{left:,.2f} left" if left >= 0 else f"{-left:,.2f} over"
    return spent / limit, f"{category}: {spent:,.2f} of {limit:,.2f} {cur}, {tail}".replace("  ", " ")


def budget_warning(category: str) -> str:
    """Called by expenses after logging: '' or a sentence when a budget is 80% used."""
    data = store.load("budgets", {})
    lines = [_budget_line(c, data[c]) for c in (category, "overall") if c in data]
    return " ".join(f"Budget watch: {text}." for share, text in lines if share >= 0.8)


@tool(
    name="budgets",
    description="Monthly spending limits per category, measured against the expenses "
                "log: 'set a food budget of 6000', 'how are my budgets'.",
    params={
        "action": S("set | status | remove"),
        "category": S("The same word as in expenses, e.g. 'food'. Leave out for all "
                      "spending together."),
        "amount": N("The limit per month."),
        "currency": S("ISO code if the user said one."),
    },
    required=["action"],
)
def budgets(args: dict, ctx: ToolContext) -> str:
    action = choice(args, "action", ("set", "status", "remove"), "status")
    category = arg_str(args, "category", "overall").lower() or "overall"
    if action == "set":
        amount = arg_num(args, "amount")
        if not 0 < amount < 1e12:
            raise ToolError("What should the monthly limit be?")
        log = store.load("expenses", [])
        currency = arg_str(args, "currency").upper() or (log[-1].get("currency", "") if log else "")
        store.change("budgets", {},
                     lambda d: d.__setitem__(category, {"amount": amount, "currency": currency}),
                     f"budget for {category}")
        return f"Budget for {category} set to {amount:,.2f} {currency} a month.".replace("  ", " ")
    if action == "remove":
        gone = store.change("budgets", {}, lambda d: d.pop(category, None),
                            f"remove the {category} budget")
        return f"Removed the {category} budget." if gone else f"There is no {category} budget."
    data = store.load("budgets", {})
    if not data:
        return "No budgets are set."
    text = "\n".join(_budget_line(c, b)[1] for c, b in sorted(data.items()))
    ctx.show("Budgets", text)
    return text


# ---- shared helpers -----------------------------------------------------------
def _action(args: dict, allowed: tuple[str, ...], default: str, aliases: dict | None = None) -> str:
    a = arg_str(args, "action", default).lower().replace(" ", "_").replace("-", "_") or default
    a = (aliases or {}).get(a, a)
    if a not in allowed:
        raise ToolError(f"Unknown action. Use {', '.join(allowed)}.")
    return a


def _amount(args: dict) -> float:
    return round(arg_num(args, "amount"), 2)


def _day(args: dict, key: str) -> dt.date | None:
    raw = arg_str(args, key)
    try:
        return dt.date.fromisoformat(raw) if raw else None
    except ValueError:
        raise ToolError("I need the date as YYYY-MM-DD.") from None


def money(amounts: dict) -> str:
    """{currency: amount} as '1,200.00 INR and 40.00 USD'."""
    return " and ".join(f"{v:,.2f} {c}".strip() for c, v in amounts.items())


def _add(totals: dict, key: object, value: float) -> None:
    totals[key] = totals.get(key, 0.0) + value


# ---- expenses -----------------------------------------------------------------
_PERIODS = ("today", "week", "month", "year", "all")


def totals(period: str = "month", category: str = "",
           today: dt.date | None = None) -> tuple[dict, dict, int]:
    """({currency: total}, {(category, currency): total}, number of entries)."""
    today = today or dt.date.today()
    start = {"today": today, "week": today - dt.timedelta(days=today.weekday()),
             "month": today.replace(day=1), "year": today.replace(month=1, day=1)
             }.get(period, dt.date.min).isoformat()
    total: dict = {}
    by_cat: dict = {}
    n = 0
    for e in store.load("expenses", []):
        cat, cur = e.get("category", "other"), e.get("currency", "")
        # A future-dated entry is not spent yet.
        if start <= str(e.get("date", "")) <= today.isoformat() and category in ("", cat):
            _add(total, cur, float(e.get("amount", 0)))
            _add(by_cat, (cat, cur), float(e.get("amount", 0)))
            n += 1
    return total, by_cat, n


@tool(
    name="expenses",
    description="Logs what the user spends and totals it: 'I spent 350 on lunch', "
                "'how much this month', 'how much on fuel'.",
    params={
        "action": S("add | summary | remove_last"),
        "amount": N(),
        "currency": S("ISO code if said or known; otherwise leave out."),
        "category": S("One word: food, transport, fuel, rent, shopping, bills..."),
        "note": S(),
        "date": S("YYYY-MM-DD if not today."),
        "period": S("For summary: today | week | month | year | all."),
    },
    required=["action"],
)
def expenses(args: dict, ctx: ToolContext) -> str:
    action = _action(args, ("add", "summary", "remove_last"), "summary",
                     {"total": "summary", "list": "summary", "undo": "remove_last"})
    category = arg_str(args, "category").lower()
    if action == "add":
        amount, day = _amount(args), _day(args, "date") or dt.date.today()
        if not 0 < amount < 1e12:
            raise ToolError("How much was it?")
        entry = {"date": day.isoformat(), "amount": amount, "category": category or "other",
                 "note": arg_str(args, "note")}

        def edit(log: list) -> None:
            # No currency said: the one used last time.
            entry["currency"] = (arg_str(args, "currency")
                                 or (log[-1].get("currency", "") if log else "")).upper()
            log.append(entry)

        store.change("expenses", [], edit, f"expense of {amount:g}")
        text = (f"Logged {amount:,.2f} {entry['currency']} for {entry['category']}. "
                f"This month so far: {money(totals('month')[0]) or 'nothing'}.")
        return f"{text.replace('  ', ' ')} {budget_warning(entry['category'])}".strip()
    if action == "remove_last":
        gone = store.change("expenses", [], lambda log: log.pop() if log else None,
                            "remove last expense")
        if not gone:
            return "There is nothing to remove."
        return f"Removed {float(gone.get('amount', 0)):,.2f} for {gone.get('category', 'other')}."
    period = arg_str(args, "period", "month").lower() or "month"
    if period not in _PERIODS:
        raise ToolError("The period can be today, week, month, year or all.")
    total, by_cat, n = totals(period, category)
    when = {"today": "today", "all": "in all"}.get(period, f"this {period}")
    if not n:
        return f"Nothing logged {when}{' for ' + category if category else ''}."
    lines = [f"{cat}: {v:,.2f} {cur}".strip()
             for (cat, cur), v in sorted(by_cat.items(), key=lambda kv: -kv[1])]
    text = f"Spent {when}: {money(total)} over {n} entries.\n" + "\n".join(lines)
    ctx.show("Expenses", text)
    return text


# ---- subscriptions --------------------------------------------------------------
_PER_YEAR = {"week": 52, "month": 12, "quarter": 4, "year": 1}
_MONTHS = {"month": 1, "quarter": 3, "year": 12}


def next_due(first: dt.date, every: str, today: dt.date) -> dt.date:
    """The first payment day on or after today. One on the 31st falls on the last day
    of a shorter month."""
    import calendar
    if first >= today:
        return first
    if every == "week":
        return today + dt.timedelta(days=(first - today).days % 7)
    step = _MONTHS[every]
    n = ((today.year - first.year) * 12 + today.month - first.month) // step * step
    while True:
        year, month = divmod(first.year * 12 + first.month - 1 + n, 12)
        day = dt.date(year, month + 1, min(first.day, calendar.monthrange(year, month + 1)[1]))
        if day >= today:
            return day
        n += step


def _payments(today: dt.date) -> list[tuple[dt.date, str, dict]]:
    """(next due, title, entry) for every stored payment that is readable, soonest first."""
    rows = []
    for title, s in store.load("subscriptions", {}).items():
        try:
            rows.append((next_due(dt.date.fromisoformat(s["first"]), s["every"], today), title, s))
        except (KeyError, TypeError, ValueError):
            continue
    return sorted(rows, key=lambda r: (r[0], r[1]))


@tool(
    name="subscriptions",
    description="Keeps track of regular payments: subscriptions, rent, insurance, bills "
                "('Netflix is 649 a month', 'what do my subscriptions cost', 'which bills "
                "are due'). It only keeps the list; it never pays or cancels anything.",
    params={
        "action": S("add | list | remove"),
        "title": S("e.g. 'netflix'."),
        "amount": N(),
        "currency": S("ISO code if said or known; otherwise leave out."),
        "every": S("week | month | quarter | year. Default month."),
        "next_payment": S("YYYY-MM-DD. Ask if the user did not say."),
    },
    required=["action"],
)
def subscriptions(args: dict, ctx: ToolContext) -> str:
    action = _action(args, ("add", "list", "remove"), "list")
    title, today = arg_str(args, "title").lower(), dt.date.today()
    if action == "add":
        every = arg_str(args, "every", "month").lower() or "month"
        if every not in _PER_YEAR:
            raise ToolError("It can be paid every week, month, quarter or year.")
        amount, first = _amount(args), _day(args, "next_payment")
        if not title or not first or not 0 < amount < 1e12:
            raise ToolError("I need what it is, how much, and when the next payment is.")

        def edit(data: dict) -> None:
            last = next(reversed(data.values()), {})
            data[title] = {"amount": amount, "every": every, "first": first.isoformat(),
                           "currency": (arg_str(args, "currency")
                                        or last.get("currency", "")).upper()}

        store.change("subscriptions", {}, edit, f"payment {title}")
        return (f"Noted: {title}, {amount:,.2f} every {every}, "
                f"next on {next_due(first, every, today):%d %B}.")
    if action == "remove":
        gone = store.change("subscriptions", {}, lambda d: d.pop(title, None),
                            f"remove payment {title}")
        return (f"Removed {title} from the list. This does not cancel it with the company."
                if gone else f"I have no payment called '{title}'.")
    rows = _payments(today)
    if not rows:
        return ("No regular payments yet. Say, for example, 'Netflix is 649 a month, "
                "next on the 5th'.")
    monthly: dict = {}
    for _, _, s in rows:
        _add(monthly, s.get("currency", ""), float(s["amount"]) * _PER_YEAR[s["every"]] / 12)
    lines = [f"{day:%d %b}: {name} {money({s.get('currency', ''): float(s['amount'])})}, "
             f"every {s['every']}" for day, name, s in rows]
    text = (f"About {money(monthly)} a month, "
            f"{money({c: v * 12 for c, v in monthly.items()})} a year.\n" + "\n".join(lines))
    ctx.show("Regular payments", text)
    return text


# ---- loans --------------------------------------------------------------------
def _balances(log: list[dict]) -> dict:
    out: dict = {}
    for e in log:
        _add(out, (e.get("person", ""), e.get("currency", "")), float(e.get("amount", 0)))
    return {k: round(v, 2) for k, v in out.items() if round(v, 2)}


def _owes(person: str, currency: str, v: float) -> str:
    amount = f"{abs(v):,.2f} {currency}".strip()
    return f"{person} owes you {amount}" if v > 0 else f"You owe {person} {amount}"


@tool(
    name="loans",
    description="Remembers money between the user and other people: 'I lent Rahul 500', "
                "'I owe Priya for dinner', 'Rahul paid me back', 'who owes me money'. It only "
                "keeps the record; it never moves money.",
    params={
        "action": S("they_owe | i_owe | settle (paid back, either way) | list"),
        "person": S(),
        "amount": N("With settle: leave out when all of it was paid."),
        "currency": S("ISO code if the user said one."),
        "note": S("What it was for."),
    },
    required=["action"],
)
def loans(args: dict, ctx: ToolContext) -> str:
    action = _action(args, ("they_owe", "i_owe", "settle", "list"), "list")
    person, currency = arg_str(args, "person").title(), arg_str(args, "currency").upper()
    amount = _amount(args)
    if action == "list":
        rows = [_owes(who, cur, v) for (who, cur), v in _balances(store.load("loans", [])).items()
                if person in ("", who)]
        if not rows:
            return f"Nothing is open with {person}." if person else "Nobody owes anybody anything."
        ctx.show("Money owed", "\n".join(rows))
        return "\n".join(rows)
    if not person:
        raise ToolError("With whom?")
    if not 0 <= amount < 1e12 or (action != "settle" and not amount):
        raise ToolError("How much?")

    def edit(log: list) -> str:
        cur = currency or (log[-1].get("currency", "") if log else "")
        change = amount if action == "they_owe" else -amount
        if action == "settle":
            open_ = {c: v for (who, c), v in _balances(log).items()
                     if who == person and currency in ("", c)}
            if len(open_) != 1:
                return "Which currency?" if open_ else f"Nothing is open with {person}."
            (cur, left), = open_.items()
            if amount > abs(left):
                return f"That is more than what is open: {_owes(person, cur, left)}."
            change = -left if not amount else -amount if left > 0 else amount
        log.append({"date": dt.date.today().isoformat(), "person": person, "currency": cur,
                    "amount": change, "note": arg_str(args, "note")})
        now = _balances(log).get((person, cur))
        return f"Noted. {_owes(person, cur, now)} now." if now else \
            f"Noted. You and {person} are even."

    return store.change("loans", [], edit, f"loan with {person}")


# ---- markets ------------------------------------------------------------------
_INDICES = ("^GSPC", "^IXIC", "BTC-USD")


def _quote_line(q: dict) -> str:
    way = "up" if q["change_pct"] >= 0 else "down"
    price = f"{q['price']:,.2f} {q.get('currency', '')}".strip()
    return f"{q['display_name']} is {way} {abs(q['change_pct']):.1f}% at {price}"


def _rule_text(w: dict) -> str:
    value = float(w.get("threshold_value", 0))
    return {"threshold_above": f"it goes above {value:,.2f}",
            "threshold_below": f"it goes below {value:,.2f}",
            }.get(w.get("rule_type", ""), f"it moves {value:g}% in a day")


@tool(
    name="market_sentry",
    description="Stock, crypto and index prices and price alerts: 'market update', 'how is "
                "NVDA doing', 'check Apple price', 'watch NVDA above 140', 'alert me if TSLA "
                "moves 5 percent', 'stop watching BTC', 'what am I watching'. Alerts are "
                "checked every few minutes while the app runs. It never trades.",
    params={
        "action": S("summary | quote | watch | unwatch | list. Default summary."),
        "symbol": S("Ticker or asset name: 'NVDA', 'AAPL', 'BTC', 'Gold', 'S&P 500'."),
        "threshold": N("Price for a crossing alert."),
        "pct_delta": N("Percentage move for an alert; 5.0 means 5% either way today."),
    },
    scheduling="WHEN_IDLE",
)
def market_sentry(args: dict, ctx: ToolContext) -> str:
    action = _action(args, ("summary", "quote", "watch", "unwatch", "list"), "summary",
                     {"overview": "summary", "indices": "summary", "check": "quote",
                      "price": "quote", "alert": "watch", "add": "watch", "remove": "unwatch",
                      "watchlist": "list", "status": "list"})
    market, symbol = ctx.services.need("market"), arg_str(args, "symbol")
    down = "I could not get market prices right now."
    if action == "summary":
        lines = [_quote_line(q) for q in map(market.quote, _INDICES) if q]
        return f"Markets today: {', '.join(lines)}." if lines else down
    if action == "list":
        watches = market.watches()
        if not watches:
            return "Nothing is on the watchlist."
        rows, live = [], True
        for w in watches:
            # After one failed quote the provider is taken as down: no more waiting.
            q = market.quote(w["symbol"]) if live else None
            live = q is not None
            now = f", now {q['price']:,.2f} {q.get('currency', '')}".rstrip() if q else ""
            rows.append(f"{w.get('display_name') or w['symbol']}: alert when {_rule_text(w)}{now}")
        ctx.show("Watchlist", "\n".join(rows))
        return "\n".join(rows)
    if not symbol:
        raise ToolError("Which stock or asset?")
    if action == "unwatch":
        return (f"Stopped watching {symbol}." if market.remove_watch(symbol)
                else f"{symbol} is not on the watchlist.")
    q = market.quote(symbol)
    if q is None:
        return f"I could not get a price for {symbol} right now."
    if action == "quote":
        return f"{_quote_line(q)} today."
    # A watch needs the live price to know which side of the line it starts on.
    if args.get("threshold") is not None:
        value = arg_num(args, "threshold")
        rule = "threshold_above" if value >= q["price"] else "threshold_below"
    else:
        value, rule = abs(arg_num(args, "pct_delta", 5.0)), "pct_delta"
    if not 0 < value < 1e12:
        raise ToolError("What price or percentage should I watch for?")
    w = market.add_watch(q["symbol"], rule, value, q["display_name"])
    return (f"Watching {q['display_name']}: I will tell you once when "
            f"{_rule_text(w)}. It is at {q['price']:,.2f} {q.get('currency', '')}".rstrip() + ".")
