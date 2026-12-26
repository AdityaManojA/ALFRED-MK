"""Market quotes and the price watchlist: one cached fetch per symbol, one loop timer."""
from __future__ import annotations

import datetime as dt
import re
import uuid
from pathlib import Path
from typing import Any
from urllib.parse import quote as _urlquote

from alfred import AlfredError, cache, log, net, paths, store

URL = "https://query1.finance.yahoo.com/v8/finance/chart/"
QUOTE_TTL_S = 60.0
CHECK_S = 300.0
MAX_WATCHES = 15
HYSTERESIS = 0.005      # a threshold alert re-arms once the price is 0.5% back past the line
RULES = ("threshold_above", "threshold_below", "pct_delta")
# The endpoint turns away clients that do not look like a browser.
_HEADERS = {"User-Agent": "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 "
                          "(KHTML, like Gecko) Version/17.2.1 Safari/605.1.15"}
_SYMBOL = re.compile(r"^[A-Z0-9^.=\-]{1,15}$")
_ALIASES = {
    "APPLE": "AAPL", "NVIDIA": "NVDA", "MICROSOFT": "MSFT", "TESLA": "TSLA", "AMAZON": "AMZN",
    "GOOGLE": "GOOGL", "ALPHABET": "GOOGL", "FACEBOOK": "META",
    "BITCOIN": "BTC-USD", "ETHEREUM": "ETH-USD", "SOLANA": "SOL-USD",
    "S&P 500": "^GSPC", "S&P": "^GSPC", "SP500": "^GSPC", "S AND P 500": "^GSPC",
    "NASDAQ": "^IXIC", "DOW": "^DJI", "DOW JONES": "^DJI",
    "GOLD": "GC=F", "OIL": "CL=F", "CRUDE": "CL=F", "SILVER": "SI=F",
}
_CRYPTO = ("BTC", "ETH", "SOL", "DOGE", "XRP", "ADA")
_NAMES = {"^GSPC": "S&P 500", "^IXIC": "Nasdaq", "^DJI": "Dow Jones", "BTC-USD": "Bitcoin",
          "ETH-USD": "Ethereum", "GC=F": "Gold", "CL=F": "Oil", "SI=F": "Silver"}
_log = log.get("services.market")


def normalize(raw: str) -> str:
    """'bitcoin' -> 'BTC-USD', 's&p 500' -> '^GSPC', 'nvda' -> 'NVDA'; '' when unusable."""
    s = " ".join(str(raw or "").upper().split())
    s = _ALIASES.get(s, s)
    if s in _CRYPTO:
        s += "-USD"
    return s if _SYMBOL.match(s) else ""


def price_text(price: float, currency: str = "") -> str:
    return f"{price:,.2f} {currency}".strip()


class MarketService:
    """Implements alfred.api.Market. Safe from any thread; checks run off the loop."""

    def __init__(self, *, session: Any = None, path: Path | None = None) -> None:
        self._session = session
        self._path = path
        self._loop: Any = None
        self._handle: Any = None
        # shortcut: alert state is in memory, so a watch still past its line speaks once
        # more after a restart; persist it in the watch entry if that annoys.
        self._fired: set[str] = set()

    @property
    def path(self) -> Path:
        return self._path or paths.data_file("watchlist.json")

    # ---- quotes ----------------------------------------------------------------
    def _fetch(self, symbol: str) -> dict | None:
        """The quote, None for an unknown symbol; NetError when the provider is down."""
        sym = normalize(symbol)
        k = cache.key("quote", symbol=sym)
        hit = cache.get(k)
        if not sym or isinstance(hit, dict):
            return dict(hit) if sym else None
        reply = net.request("GET", URL + _urlquote(sym, safe=""), headers=_HEADERS, timeout=6,
                            params={"interval": "1d", "range": "1d"})
        if reply.status == 404:
            return None
        if reply.status != 200:
            raise net.NetError(f"The market data service answered {reply.status}.")
        try:
            meta = reply.json()["chart"]["result"][0]["meta"]
            price = float(meta["regularMarketPrice"])
            prev = float(meta.get("chartPreviousClose") or meta.get("previousClose") or 0)
        except (ValueError, TypeError, KeyError, IndexError):
            return None
        q = {"symbol": sym, "price": price,
             "display_name": _NAMES.get(sym) or str(meta.get("shortName") or sym),
             "change_pct": round((price - prev) / prev * 100, 2) if prev else 0.0,
             # An index is counted in points, not money.
             "currency": "" if sym.startswith("^") else str(meta.get("currency") or "")}
        cache.put(k, q, QUOTE_TTL_S)
        return dict(q)

    def quote(self, symbol: str) -> dict | None:
        try:
            return self._fetch(symbol)
        except AlfredError as e:
            _log.info("quote failed: %s", e)
            return None

    # ---- watchlist -------------------------------------------------------------
    def watches(self) -> list[dict]:
        return [w for w in store.load_file(self.path, [])
                if isinstance(w, dict) and w.get("active", True) and w.get("symbol")]

    def add_watch(self, symbol: str, rule_type: str, threshold_value: float,
                  display_name: str = "") -> dict:
        """Stores the watch (replacing the same rule on the same symbol) and arms the timer."""
        sym = normalize(symbol)
        if not sym or rule_type not in RULES:
            raise AlfredError("I need a ticker symbol and a price or a percentage to watch.")
        item = {"watch_id": f"mkt_{uuid.uuid4().hex[:8]}", "symbol": sym, "rule_type": rule_type,
                "threshold_value": float(threshold_value),
                "created_at": dt.datetime.now().isoformat(timespec="seconds"),
                "active": True, "display_name": display_name or _NAMES.get(sym, sym)}

        def edit(data: list) -> None:
            same = [w for w in data if isinstance(w, dict) and w.get("symbol") == sym
                    and w.get("rule_type") == rule_type]
            active = [w for w in data if isinstance(w, dict) and w.get("active", True)]
            if len(active) - len([w for w in same if w.get("active", True)]) >= MAX_WATCHES:
                raise AlfredError(f"The watchlist is full at {MAX_WATCHES}. Remove one first.")
            data[:] = [w for w in data if w not in same] + [item]

        store.change_file(self.path, [], edit, f"watch on {item['display_name']}")
        self._rearm()
        return dict(item)

    def remove_watch(self, symbol_or_id: str) -> int:
        want, sym = str(symbol_or_id or "").strip(), normalize(symbol_or_id)

        def edit(data: list) -> int:
            keep = [w for w in data if not (isinstance(w, dict) and (
                w.get("watch_id") == want or (sym and w.get("symbol") == sym)))]
            gone = len(data) - len(keep)
            data[:] = keep
            return gone

        gone = store.change_file(self.path, [], edit, f"remove the watch on {want}")
        self._rearm()
        return gone

    # ---- alerts ----------------------------------------------------------------
    def start(self, loop: Any) -> None:
        self._loop = loop
        loop.call_soon_threadsafe(self._arm)

    def stop(self) -> None:
        loop, self._loop = self._loop, None
        if loop is not None:
            loop.call_soon_threadsafe(self._disarm)

    def _rearm(self) -> None:
        if self._loop is not None:
            self._loop.call_soon_threadsafe(self._arm)

    def _disarm(self) -> None:
        if self._handle is not None:
            self._handle.cancel()
            self._handle = None

    def _arm(self) -> None:
        """One timer while there is something to watch; none otherwise."""
        if self._loop is None or not self.watches():
            self._disarm()
        elif self._handle is None:
            self._handle = self._loop.call_at(self._loop.time() + CHECK_S, self._tick)

    def _tick(self) -> None:
        self._handle = None
        if self._loop is not None:
            self._loop.run_in_executor(None, self._run)   # the fetch must not block the loop

    def _run(self) -> None:
        try:
            self.check()
        except Exception:  # a bad watch file or quote must not end the polling
            _log.exception("market check failed")
        self._rearm()

    def check(self) -> list[str]:
        """One pass over the watchlist. Returns (and says) the alerts that fired."""
        said: list[str] = []
        for w in self.watches():
            try:
                q = self._fetch(w["symbol"])
                text = self._evaluate(w, q) if q else ""
            except net.NetError:
                break       # provider down: the rest would only time out too
            except (KeyError, TypeError, ValueError):
                continue
            if text:
                said.append(text)
                if self._session is not None:
                    self._session.say(text, key=f"market_{w.get('watch_id', '')}")
        return said

    def _evaluate(self, w: dict, q: dict) -> str:
        rule, line, price = w["rule_type"], float(w["threshold_value"]), q["price"]
        move = abs(q["change_pct"])
        if rule == "pct_delta":
            met, clear = move >= line, move < line * 0.9
        elif rule == "threshold_above":
            met, clear = price >= line, price < line * (1 - HYSTERESIS)
        elif rule == "threshold_below":
            met, clear = price <= line, price > line * (1 + HYSTERESIS)
        else:
            return ""
        wid = str(w.get("watch_id") or w["symbol"])
        if clear:
            self._fired.discard(wid)
        if not met or wid in self._fired:
            return ""
        self._fired.add(wid)
        name, now = w.get("display_name") or q["display_name"], price_text(price, q["currency"])
        if rule == "pct_delta":
            way = "up" if q["change_pct"] >= 0 else "down"
            return f"{name} is {way} {move:.1f}% today, at {now}."
        word = "risen above" if rule == "threshold_above" else "fallen below"
        return f"{name} has {word} {price_text(line, q['currency'])}. It is at {now}."
