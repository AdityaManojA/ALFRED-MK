"""Single entry point for the assistant's one-shot (non-conversational) Gemini calls.

Everything that is not the live microphone conversation — reading a screenshot,
parsing a page, turning a request into a shell command, classifying a prompt —
comes through :func:`call`. It gives every request a deadline, and it walks a
small ladder of models so one model being rate-limited or slow does not take the
feature down with it. The live model leads the ladder because it draws on a
different quota pool than the REST text models, so ordinary one-shot work does
not drain the pool the spoken conversation depends on. Grounded web search stays
on REST, since the live transport cannot carry grounding metadata.
"""
from __future__ import annotations

import asyncio
import json
import logging
import re
import threading
import time

logger = logging.getLogger(__name__)

# Tiers are plain model identifiers so a caller can also pass its own.
FAST = "gemini-flash-lite-latest"
SMART = "gemini-flash-latest"
SEARCH = "gemini-flash-latest"
LIVE = "models/gemini-3.1-flash-live-preview"

DEFAULT_TIMEOUT_MS = 60_000
MIN_TIMEOUT_MS = 5_000
_COOLDOWN_SECONDS = 60.0

# REST models tried after the live model, in order, for a non-search request.
_REST_LADDER = ("gemini-3.1-flash-lite", FAST, SMART)

_cooldowns: dict[str, float] = {}
_cool_lock = threading.Lock()
_live_model_override: str | None = None
_key_cache: str | None = None


def _cool(model: str) -> None:
    """Put ``model`` on cooldown for _COOLDOWN_SECONDS."""
    with _cool_lock:
        _cooldowns[model] = time.monotonic() + _COOLDOWN_SECONDS


def _cooling(model: str) -> bool:
    """Return True if ``model`` is still cooling down; clears expired entries."""
    with _cool_lock:
        until = _cooldowns.get(model)
        if until is None:
            return False
        if time.monotonic() >= until:
            del _cooldowns[model]
            return False
        return True


def api_key(refresh: bool = False):
    """The Gemini key from config/api_keys.json. Cached; never raises."""
    global _key_cache
    if _key_cache is not None and not refresh:
        return _key_cache
    try:
        from memory import config_manager
        _key_cache = config_manager.get_gemini_key()
    except Exception:
        _key_cache = None
    return _key_cache


def client(timeout_ms: int = DEFAULT_TIMEOUT_MS, key: str | None = None):
    """A configured genai.Client with a deadline on it. Raises if there is no key."""
    key = key or api_key()
    if not key:
        raise RuntimeError("No Gemini API key configured.")
    from google import genai
    ms = max(int(timeout_ms or DEFAULT_TIMEOUT_MS), MIN_TIMEOUT_MS)
    return genai.Client(api_key=key, http_options={"timeout": ms})


class _Reply:
    """What a Live turn hands back, shaped like the REST response's `.text`."""
    __slots__ = ("text",)

    def __init__(self, text: str):
        """Store the reply text."""
        self.text = text


def set_live_model(model: str | None) -> None:
    """Let main.py point the ladder's live rung at whatever model it is running."""
    global _live_model_override
    _live_model_override = model


def _live_model() -> str:
    """Whatever main.py is running, so upgrading the assistant upgrades this."""
    return _live_model_override or LIVE


def _to_live_parts(contents):
    """REST `contents` -> Live `parts`. Accepts a bare string, a list of strings/parts."""
    if contents is None:
        return []
    if isinstance(contents, str):
        return [{"text": contents}]
    parts = []
    for item in contents:
        if isinstance(item, str):
            parts.append({"text": item})
        elif isinstance(item, dict):
            parts.append(item)
    return parts


def _rest_generate(model: str, contents, config, timeout_ms: int, key):
    cl = client(timeout_ms=timeout_ms, key=key)
    kwargs = {"model": model, "contents": contents}
    if config is not None:
        kwargs["config"] = config
    return cl.models.generate_content(**kwargs)


def _live_turn(parts, system, key, timeout_s: float) -> str:
    """Run one Live API session turn with ``parts`` and return its transcribed reply text."""
    async def _run() -> str:
        from google import genai
        cl = genai.Client(api_key=key or api_key())
        config = {"response_modalities": ["AUDIO"], "output_audio_transcription": {}}
        if system:
            config["system_instruction"] = system
        collected: list[str] = []
        async with cl.aio.live.connect(model=_live_model(), config=config) as session:
            await session.send_client_content(turns={"role": "user", "parts": parts}, turn_complete=True)
            async for response in session.receive():
                sc = getattr(response, "server_content", None)
                tr = getattr(sc, "output_transcription", None) if sc else None
                if tr and getattr(tr, "text", None):
                    collected.append(tr.text)
                if sc and getattr(sc, "turn_complete", False):
                    break
        return "".join(collected).strip()

    return asyncio.wait_for(_run(), timeout=timeout_s)


def _live_call(contents, config, timeout_ms: int, key):
    """One throwaway Live session, run on its own loop in its own thread."""
    parts = _to_live_parts(contents)
    system = None
    if isinstance(config, dict):
        system = config.get("system_instruction")
    timeout_s = max(int(timeout_ms or DEFAULT_TIMEOUT_MS), MIN_TIMEOUT_MS) / 1000.0

    result: dict = {}

    def _worker():
        loop = asyncio.new_event_loop()
        try:
            asyncio.set_event_loop(loop)
            result["text"] = loop.run_until_complete(_live_turn(parts, system, key, timeout_s))
        except Exception as e:
            result["error"] = e
        finally:
            loop.close()

    t = threading.Thread(target=_worker, daemon=True)
    t.start()
    t.join(timeout_s + 2.0)
    if "error" in result:
        raise result["error"]
    return _Reply(result.get("text", ""))


def call(contents, tier: str = SMART, config=None, timeout_ms: int | None = None, key=None):
    """Run one generation, walking the ladder until one answers."""
    timeout_ms = timeout_ms or DEFAULT_TIMEOUT_MS
    key = key or api_key()

    # Grounded search cannot use the live transport; stay on REST.
    if tier == SEARCH:
        try:
            return _rest_generate(SEARCH, contents, config, timeout_ms, key)
        except Exception as e:
            logger.warning("Gemini SEARCH call failed: %s", e)
            _cool(SEARCH)
            return _Reply("")

    # Live leads, then the REST ladder (deduplicated, cooling rungs skipped).
    ladder: list[tuple[str, bool]] = [(_live_model(), True)]
    for model in (tier, *_REST_LADDER):
        if model and model != _live_model() and model not in [m for m, _ in ladder]:
            ladder.append((model, False))

    for model, is_live in ladder:
        if _cooling(model):
            continue
        try:
            if is_live:
                return _live_call(contents, config, timeout_ms, key)
            return _rest_generate(model, contents, config, timeout_ms, key)
        except Exception as e:
            logger.warning("Gemini call on %s failed: %s", model, e)
            _cool(model)
    return _Reply("")


def text(contents, tier: str = SMART, config=None, timeout_ms: int | None = None, key=None, default: str = "") -> str:
    """`call`, reduced to the reply text. `default` when nothing answered."""
    try:
        resp = call(contents, tier=tier, config=config, timeout_ms=timeout_ms, key=key)
        return (getattr(resp, "text", None) or default).strip() or default
    except Exception:
        return default


_FENCE = re.compile(r"```(?:json)?\s*(.*?)\s*```", re.DOTALL)


def as_json(contents, tier: str = SMART, config=None, timeout_ms: int | None = None, key=None, default=None):
    """`text`, parsed as JSON, tolerating the fences and prose a model wraps it in."""
    raw = text(contents, tier=tier, config=config, timeout_ms=timeout_ms, key=key, default="")
    if not raw:
        return default
    candidates = [raw]
    m = _FENCE.search(raw)
    if m:
        candidates.insert(0, m.group(1))
    brace = re.search(r"[\{\[].*[\}\]]", raw, re.DOTALL)
    if brace:
        candidates.append(brace.group(0))
    for candidate in candidates:
        try:
            return json.loads(candidate)
        except Exception:
            continue
    return default
