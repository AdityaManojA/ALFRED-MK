"""One-shot Gemini calls (the LLM Protocol). The only importer of google.genai
outside the live link. Every call has a deadline, walks a model ladder and never raises."""
from __future__ import annotations

import json
import logging
import re
import threading
import time
from typing import Any, Callable, Sequence

from alfred import log as alog

LADDERS: dict[str, tuple[str, ...]] = {
    "fast": ("gemini-3.5-flash-lite", "gemini-3.1-flash-lite", "gemini-flash-lite-latest"),
    "smart": ("gemini-3.5-flash-lite", "gemini-3.1-flash-lite", "gemini-flash-latest"),
    "search": ("gemini-3.5-flash-lite", "gemini-3.1-flash-lite", "gemini-flash-latest",
               "gemini-flash-lite-latest"),
}
COOLDOWN_S = 300.0          # a model that answered 429 or 404 is skipped this long
SEARCH_BREAKER_S = 900.0    # grounding has its own small quota; stop asking for 15 minutes
MIN_TIMEOUT_S = 10.0        # the API rejects shorter deadlines

_log = alog.get(__name__)


def _is_quota(e: Exception) -> bool:      # whole number only: "14290 ms" is not a 429
    return getattr(e, "code", None) == 429 or bool(
        re.search(r"\b429\b|RESOURCE_EXHAUSTED", str(e)))


def _is_gone(e: Exception) -> bool:
    return getattr(e, "code", None) == 404 or bool(
        re.search(r"\b404\b|no longer available", str(e)))


def _reply_text(resp: Any) -> str:
    try:
        return str(getattr(resp, "text", None) or "").strip()
    except Exception:       # .text raises on a reply with no text part
        return ""


def parse_json(raw: str) -> Any | None:
    """The JSON inside a reply, tolerating the fences and prose a model wraps it in."""
    spans = [(i, raw.rfind(b)) for a, b in (("{", "}"), ("[", "]"))
             if (i := raw.find(a)) >= 0]
    for i, j in sorted(spans):          # outermost first: a list of objects is a list
        if i < j:
            try:
                return json.loads(raw[i:j + 1])
            except ValueError:
                continue
    return None


class Gemini:
    def __init__(self, config: Any = None, *, client: Any = None,
                 clock: Callable[[], float] = time.monotonic) -> None:
        """config: alfred.config.Config (default: the process one). client: anything
        with .models.generate_content(model=, contents=, config=), for tests."""
        self._config = config
        self._client = client
        self._client_key = ""
        self._clock = clock
        self._lock = threading.Lock()
        self._cool: dict[str, float] = {}
        self._search_blocked_until = 0.0

    # ---- LLM Protocol ------------------------------------------------------
    def text(self, prompt: str, *, tier: str = "fast", parts: Sequence[tuple[bytes, str]] = (),
             timeout_s: float = 20.0, default: str = "") -> str:
        return self._run(prompt, tier, parts, timeout_s, {})[0] or default

    def json(self, prompt: str, *, tier: str = "fast", parts: Sequence[tuple[bytes, str]] = (),
             timeout_s: float = 20.0) -> Any | None:
        raw = self._run(prompt, tier, parts, timeout_s,
                        {"response_mime_type": "application/json"})[0]
        return parse_json(raw) if raw else None

    def search(self, query: str, *, timeout_s: float = 20.0) -> str:
        with self._lock:
            if self._clock() < self._search_blocked_until:
                return ""
        text, quota = self._run(query, "search", (), timeout_s,
                                {"tools": [{"google_search": {}}]})
        if not text and quota:
            with self._lock:
                self._search_blocked_until = self._clock() + SEARCH_BREAKER_S
            _log.warning("grounded search is out of quota; paused for 15 minutes")
        return text

    # ---- internals ---------------------------------------------------------
    def _get_client(self) -> Any:
        if self._client is not None and not self._client_key:
            return self._client                      # injected
        if self._config is None:
            from alfred.config import get_config
            self._config = get_config()
        key = self._config.api_key()
        if not key:
            return None
        with self._lock:
            if self._client is None or key != self._client_key:
                from google import genai
                for name in ("google.genai", "google_genai"):   # the SDK logs every retry
                    logging.getLogger(name).setLevel(logging.ERROR)
                self._client, self._client_key = genai.Client(api_key=key), key
            return self._client

    def _usable(self, tier: str) -> list[str]:
        ladder = LADDERS.get(tier) or LADDERS["fast"]
        now = self._clock()
        with self._lock:
            warm = [m for m in ladder if max(self._cool.get(m, 0.0), self._cool.get(
                "search:" + m if tier == "search" else m, 0.0)) <= now]
        return warm or list(ladder)     # everything cooling: better to try than to give up

    def _run(self, prompt: str, tier: str, parts: Sequence[tuple[bytes, str]],
             timeout_s: float, extra: dict) -> tuple[str, bool]:
        """(reply text or '', whether a quota error was seen). Never raises."""
        quota = False
        try:
            client = self._get_client()
            if client is None:
                _log.warning("no Gemini API key is configured")
                return "", False
            timeout_s = max(MIN_TIMEOUT_S, float(timeout_s))
            contents = [{"role": "user", "parts": [
                *({"inline_data": {"data": data, "mime_type": mime}} for data, mime in parts),
                {"text": str(prompt)}]}]
            config = {"http_options": {"timeout": int(timeout_s * 1000)}, **extra}
            started = self._clock()
            for model in self._usable(tier):
                # a rung that used the whole deadline timed out; do not double the wait
                if self._clock() - started >= timeout_s:
                    break
                try:
                    text = _reply_text(client.models.generate_content(
                        model=model, contents=contents, config=config))
                    if text:
                        return text, quota
                    _log.info("%s: empty reply", model)
                except Exception as e:
                    quota = quota or _is_quota(e)
                    if _is_quota(e) or _is_gone(e):
                        # grounding has its own quota: its 429 must not bench the
                        # model for plain text calls
                        key = "search:" + model if tier == "search" else model
                        with self._lock:
                            self._cool[key] = self._clock() + COOLDOWN_S
                    _log.warning("%s: %s: %s", model, type(e).__name__,
                                 alog.redact(str(e))[:140])
        except Exception as e:      # SDK missing, bad config object: still never raise
            _log.warning("one-shot call failed: %s: %s", type(e).__name__,
                         alog.redact(str(e))[:140])
        return "", quota
