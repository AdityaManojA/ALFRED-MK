"""Long-term memory store backed by ``memory/long_term.json``.

Memory is a dict of categories; each category is a dict of ``key -> entry`` and
each entry is either a bare string or ``{"value": str, "updated": "YYYY-MM-DD"}``.
A ``sessions`` list keeps short summaries of past conversations. The store is
bounded: when it grows past ``MEMORY_MAX_CHARS`` the oldest entries are dropped
first. Nothing here calls a model or the network — recall is plain lexical
scoring so it stays cheap enough to run on every turn.
"""
from __future__ import annotations

import json
import re
import sys
from datetime import datetime
from pathlib import Path
from threading import Lock


def get_base_dir() -> Path:
    """Return the app root: the executable's folder when frozen, else the repo root."""
    if getattr(sys, "frozen", False):
        return Path(sys.executable).resolve().parent
    return Path(__file__).resolve().parent.parent


BASE_DIR = get_base_dir()
MEMORY_PATH = BASE_DIR / "memory" / "long_term.json"

MAX_VALUE_LENGTH = 500
MEMORY_MAX_CHARS = 12000
PROMPT_CORE_CHARS = 4000
PROMPT_INDEX_CHARS = 1500
PROMPT_MAX_PER_CATEGORY = 12

CATEGORIES = ("identity", "preferences", "projects", "relationships", "wishes", "notes")

_LOCK = Lock()
_TRIM_NOTIFIER = None
_FAR_FUTURE = "9999-12-31"


def _empty_memory() -> dict:
    """Return a fresh memory dict with every standard category empty."""
    mem = {cat: {} for cat in CATEGORIES}
    mem["sessions"] = []
    return mem


def load_memory() -> dict:
    """Load long-term memory from disk, filling in missing categories."""
    try:
        data = json.loads(MEMORY_PATH.read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            data = {}
    except (OSError, ValueError):
        data = {}
    for cat in CATEGORIES:
        if not isinstance(data.get(cat), dict):
            data[cat] = {}
    if not isinstance(data.get("sessions"), list):
        data["sessions"] = []
    return data


def _all_entries(memory: dict):
    """Yield (category, key, entry) tuples for every valid memory entry."""
    for cat, bucket in memory.items():
        if not isinstance(bucket, dict):
            continue
        for key, entry in bucket.items():
            yield cat, key, entry


def set_trim_notifier(fn) -> None:
    """Register a callable(str) that surfaces trims to the user."""
    global _TRIM_NOTIFIER
    _TRIM_NOTIFIER = fn


def _entry_date(entry) -> str:
    if isinstance(entry, dict):
        raw = str(entry.get("updated", "")).strip()
        if re.fullmatch(r"\d{4}-\d{2}-\d{2}", raw):
            return raw
    return _FAR_FUTURE


def _trim_to_limit(memory: dict) -> dict:
    """Drop the oldest entries until the serialized memory fits MEMORY_MAX_CHARS.

    O(N log N): entries are costed once and sorted by date, then the newest are
    kept up to the budget. Non-dict top-level values (e.g. the sessions list) are
    preserved untouched.
    """
    if len(json.dumps(memory, ensure_ascii=False)) <= MEMORY_MAX_CHARS:
        return memory

    preserved = {k: v for k, v in memory.items() if not isinstance(v, dict)}
    priced = []
    for cat, key, entry in _all_entries(memory):
        cost = len(json.dumps({key: entry}, ensure_ascii=False)) + 1
        priced.append((_entry_date(entry), cat, key, entry, cost))

    # Newest first, so the budget is spent on the most recent facts.
    priced.sort(key=lambda row: row[0], reverse=True)

    overhead = len(json.dumps({**preserved, **{cat: {} for cat in memory if isinstance(memory[cat], dict)}}, ensure_ascii=False))
    budget = MEMORY_MAX_CHARS - overhead
    kept: list[tuple] = []
    running = 0
    for row in priced:
        if running + row[4] > budget:
            continue
        running += row[4]
        kept.append(row)

    trimmed = {cat: {} for cat in memory if isinstance(memory[cat], dict)}
    trimmed.update(preserved)
    # Oldest-first insertion so a final overshoot is corrected by popping the oldest.
    for _, cat, key, entry, _cost in sorted(kept, key=lambda r: r[0]):
        trimmed[cat][key] = entry

    kept_oldest_first = sorted(kept, key=lambda r: r[0])
    idx = 0
    while idx < len(kept_oldest_first) and len(json.dumps(trimmed, ensure_ascii=False)) > MEMORY_MAX_CHARS:
        _, cat, key, _entry, _cost = kept_oldest_first[idx]
        trimmed[cat].pop(key, None)
        idx += 1

    dropped = len(priced) - (len(kept_oldest_first) - idx)
    if dropped > 0 and _TRIM_NOTIFIER:
        try:
            _TRIM_NOTIFIER(f"Trimmed {dropped} old memory entr{'y' if dropped == 1 else 'ies'} to stay within limit.")
        except Exception:
            pass
    return trimmed


def save_memory(memory: dict) -> None:
    """Trim the memory to its size limit and write it to long_term.json."""
    trimmed = _trim_to_limit(memory)
    MEMORY_PATH.parent.mkdir(parents=True, exist_ok=True)
    MEMORY_PATH.write_text(json.dumps(trimmed, indent=2, ensure_ascii=False), encoding="utf-8")


def _truncate_value(val: str) -> str:
    """Truncate a string longer than MAX_VALUE_LENGTH, appending an ellipsis."""
    text = str(val)
    if len(text) <= MAX_VALUE_LENGTH:
        return text
    return text[: MAX_VALUE_LENGTH - 1].rstrip() + "…"


def _recursive_update(target: dict, updates: dict) -> bool:
    """Merge updates into target, stamping leaf values with today's date."""
    today = datetime.now().strftime("%Y-%m-%d")
    changed = False
    for key, value in updates.items():
        if isinstance(value, dict) and not {"value", "updated"} & set(value):
            child = target.get(key)
            if not isinstance(child, dict):
                child = {}
                target[key] = child
            changed = _recursive_update(child, value) or changed
            continue
        new_value = value.get("value") if isinstance(value, dict) else value
        new_value = _truncate_value(new_value)
        existing = target.get(key)
        existing_value = _entry_value(existing) if existing is not None else None
        if existing_value != new_value:
            target[key] = {"value": new_value, "updated": today}
            changed = True
    return changed


def update_memory(memory_update: dict) -> dict:
    """Merge an update into stored memory, saving only if something changed."""
    with _LOCK:
        memory = load_memory()
        if _recursive_update(memory, memory_update or {}):
            save_memory(memory)
        return memory


def _entry_value(entry) -> str:
    """Accept both the {'value': ..., 'updated': ...} shape and a bare string."""
    if isinstance(entry, dict):
        return str(entry.get("value", ""))
    return str(entry)


def _pretty(key: str) -> str:
    """Return the key with underscores replaced by spaces."""
    return key.replace("_", " ")


def format_memory_for_prompt(memory: dict | None) -> str:
    """Build the memory block that goes into the system prompt."""
    if not memory:
        return ""
    lines: list[str] = []
    for cat in memory:
        bucket = memory.get(cat)
        if not isinstance(bucket, dict) or not bucket:
            continue
        rows = list(bucket.items())[:PROMPT_MAX_PER_CATEGORY]
        rendered = [f"  - {_pretty(key)}: {_entry_value(entry)}" for key, entry in rows]
        if rendered:
            lines.append(f"{_pretty(cat).title()}:")
            lines.extend(rendered)
    block = "\n".join(lines)
    if len(block) > PROMPT_CORE_CHARS:
        block = block[:PROMPT_CORE_CHARS].rstrip() + "\n  …"
    return block


def _score(query_words: list[str], cat: str, key: str, value: str) -> int:
    """Cheap lexical relevance. No embeddings, no network, no model call."""
    haystack = f"{cat} {key} {value}".lower()
    tokens = set(re.findall(r"[a-z0-9]+", haystack))
    score = 0
    for word in query_words:
        if word in tokens:
            score += 2
        elif word in haystack:
            score += 1
    return score


def search_memory(query: str, limit: int = 8) -> str:
    """Find stored facts matching `query`. Backs the recall_memory tool."""
    memory = load_memory()
    words = [w for w in re.findall(r"[a-z0-9]+", (query or "").lower())]
    scored = []
    for cat, key, entry in _all_entries(memory):
        value = _entry_value(entry)
        s = _score(words, cat, key, value) if words else 1
        if s > 0:
            scored.append((s, cat, key, value))
    if not scored:
        return "No stored facts match that."
    scored.sort(key=lambda row: row[0], reverse=True)
    lines = [f"- {_pretty(key)}: {value}" for _s, _cat, key, value in scored[:limit]]
    return "\n".join(lines)


def all_entries_for_ui() -> list[dict]:
    """Flat list for the memory panel: what ALFRED knows, and when it learned it."""
    memory = load_memory()
    rows = []
    for cat, key, entry in _all_entries(memory):
        if cat == "sessions":
            continue
        updated = entry.get("updated", "") if isinstance(entry, dict) else ""
        rows.append({
            "category": cat,
            "key": key,
            "label": _pretty(key),
            "value": _entry_value(entry),
            "updated": updated,
        })
    return rows


def remember(key: str, value: str, category: str = "notes") -> str:
    """Store a value under category/key (unknown categories become 'notes')."""
    cat = category if category in CATEGORIES else "notes"
    update_memory({cat: {key: _truncate_value(value)}})
    return f"Noted under {cat}: {_pretty(key)}."


def forget(key: str, category: str = "notes") -> str:
    """Delete category/key from memory and return a status message."""
    with _LOCK:
        memory = load_memory()
        bucket = memory.get(category)
        if isinstance(bucket, dict) and key in bucket:
            del bucket[key]
            save_memory(memory)
            return f"Forgot {_pretty(key)}."
        return f"Nothing stored under {_pretty(key)}."


forget_memory = forget


def save_session_summary(summary: str, language: str = "") -> None:
    """Append a 1-2 sentence session summary to long_term.json['sessions']."""
    text = (summary or "").strip()
    if not text:
        return
    with _LOCK:
        memory = load_memory()
        sessions = memory.setdefault("sessions", [])
        sessions.append({
            "summary": _truncate_value(text),
            "language": language or "",
            "when": datetime.now().strftime("%Y-%m-%d %H:%M"),
        })
        save_memory(memory)


def pop_last_session() -> dict | None:
    """Return AND remove the most recent session entry."""
    with _LOCK:
        memory = load_memory()
        sessions = memory.get("sessions")
        if not isinstance(sessions, list) or not sessions:
            return None
        last = sessions.pop()
        save_memory(memory)
        return last
