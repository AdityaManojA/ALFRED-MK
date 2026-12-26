"""Web search and news behind the alfred.api.Search Protocol."""
from __future__ import annotations

import threading
import time
from typing import Any, Callable
from urllib.parse import urlparse

from alfred import cache, log

CACHE_S = 900.0      # a good answer is reused this long
BREAKER_S = 900.0    # grounding is skipped this long after a quota error
DDG_BOUND_S = 6.0
NEWS_BOUND_S = 5.0
_log = log.get("services.search")


def _bounded(fn: Callable[[], Any], seconds: float) -> Any:
    """fn() on a daemon thread; None when it fails or is not back in time."""
    box: list[Any] = []

    def run() -> None:
        try:
            box.append(fn())
        except Exception as e:
            _log.warning("search backend failed: %s", type(e).__name__)

    t = threading.Thread(target=run, name="search", daemon=True)
    t.start()
    t.join(seconds)
    return box[0] if box else None


def _ddgs() -> Any:
    from ddgs import DDGS
    return DDGS()


def _host(url: str) -> str:
    return urlparse(url).netloc.removeprefix("www.")


class WebSearch:
    """web(): Google grounding through the llm, DuckDuckGo when that has no answer.
    news(): DuckDuckGo news, grounding when that has none. Failures are '' / []."""

    def __init__(self, llm: Any = None, *, clock: Callable[[], float] = time.monotonic,
                 ddgs: Callable[[], Any] = _ddgs) -> None:
        self._llm = llm
        self._clock = clock
        self._ddgs = ddgs
        self._blocked_until = 0.0

    # ---- Search Protocol -----------------------------------------------------
    def web(self, query: str, *, mode: str = "search") -> str:
        query = " ".join(str(query or "").split())
        if not query:
            return ""
        k = cache.key("web", mode=mode, q=query.lower())
        hit = cache.get(k)
        if hit:
            return str(hit)
        if mode == "news":
            text = "\n".join(self._line(n) for n in self.news(query, 5))
        else:
            text = self._grounded(query) or self._ddg_text(query)
        if text:
            cache.put(k, text, CACHE_S)
        return text

    def news(self, query: str, max_results: int = 5) -> list[dict]:
        query = " ".join(str(query or "").split()) or "world news today"
        n = max(1, min(int(max_results or 5), 10))
        k = cache.key("news", n=n, q=query.lower())
        hit = cache.get(k)
        if hit:
            return [dict(item) for item in hit]  # type: ignore[union-attr]
        rows = _bounded(lambda: self._ddgs().news(query, max_results=n), NEWS_BOUND_S) or []
        items = [{"title": str(r.get("title") or "").strip(), "url": str(r.get("url") or ""),
                  "source": str(r.get("source") or _host(str(r.get("url") or ""))),
                  "snippet": str(r.get("body") or "").strip(), "date": str(r.get("date") or "")}
                 for r in rows if isinstance(r, dict) and r.get("title")][:n]
        if not items:
            raw = self._grounded(f"Latest news headlines today about {query}. "
                                 f"{n} headlines, one per line, no commentary.")
            lines = [ln.strip(" \t-*•0123456789.)") for ln in raw.splitlines()]
            items = [{"title": ln, "url": "", "source": "Google", "snippet": "", "date": ""}
                     for ln in lines if len(ln) > 12][:n]
        if items:
            cache.put(k, items, CACHE_S)
        return items

    # ---- internals -----------------------------------------------------------
    def quota_open(self) -> bool:
        return self._clock() < self._blocked_until

    def _grounded(self, query: str) -> str:
        if self._llm is None or self.quota_open():
            return ""
        try:
            return str(self._llm.search(query) or "").strip()
        except Exception as e:
            if "429" in str(e) or "RESOURCE_EXHAUSTED" in str(e):
                self._blocked_until = self._clock() + BREAKER_S
                _log.warning("grounded search is out of quota; paused for 15 minutes")
            else:
                _log.warning("grounded search failed: %s", type(e).__name__)
            return ""

    def _ddg_text(self, query: str) -> str:
        rows = _bounded(lambda: self._ddgs().text(query, max_results=5), DDG_BOUND_S) or []
        return "\n".join(
            f"{r.get('title', '')}: {r.get('body', '')} ({_host(str(r.get('href') or ''))})"
            for r in rows if isinstance(r, dict) and r.get("title"))

    @staticmethod
    def _line(item: dict) -> str:
        source = f" ({item['source']})" if item.get("source") else ""
        return f"{item['title']}{source}"
