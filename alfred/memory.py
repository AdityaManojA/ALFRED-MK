"""Long-term memory over memory/long_term.json (the Memory Protocol).

File shape, unchanged from legacy: {category: {key: {"value", "updated"}}} for the
standard categories and any the model invented, entries may be bare strings,
plus "sessions" (list) and "monitors" (dict) which are not fact categories."""
from __future__ import annotations

import datetime as dt
import re
from pathlib import Path
from typing import Any

from alfred import AlfredError, paths, store

MAX_VALUE = 380
MAX_SUMMARY = 280
MAX_SESSIONS = 3
PROMPT_CORE_CHARS = 900
PROMPT_INDEX_CHARS = 420
PROMPT_PER_CATEGORY = 6
RESERVED = ("sessions", "monitors")
HEADER = "[WHAT YOU KNOW ABOUT THIS PERSON — use naturally, never recite like a list]"
INDEX_HEADER = ("[ALSO REMEMBERED — values not shown here. Call recall_memory with a "
                "keyword to read any of these before saying you do not know]")
_IDENTITY_FIELDS = ("name", "age", "birthday", "city", "job", "language", "school",
                    "nationality")
_LABELS = {"preferences": "Preferences", "projects": "Active projects / goals",
           "relationships": "People in their life", "wishes": "Wishes / plans",
           "notes": "Notes"}


def _value(entry: Any) -> str:
    """Entries are {'value', 'updated'} or, from old versions, a bare string."""
    if isinstance(entry, dict):
        entry = entry.get("value")
    return " ".join(str(entry or "").split())   # one line: it goes into the prompt


def _pretty(key: str) -> str:
    return str(key).replace("_", " ").strip()


def _slug(name: str) -> str:
    return "_".join(str(name).strip().lower().split())


class LongTermMemory:
    def __init__(self, path: Path | None = None) -> None:
        """path defaults to paths.memory_file(), resolved at each use."""
        self._path = path

    @property
    def path(self) -> Path:
        return self._path or paths.memory_file()

    def _load(self) -> dict:
        return store.load_file(self.path, {})

    def _facts(self, data: dict) -> list[tuple[str, str, str, str]]:
        """(category, key, value, updated) for every non-empty fact."""
        return [(cat, key, _value(entry),
                 str(entry.get("updated") or "") if isinstance(entry, dict) else "")
                for cat, items in data.items()
                if isinstance(items, dict) and cat not in RESERVED
                for key, entry in items.items() if _value(entry)]

    # ---- Memory Protocol ---------------------------------------------------
    def get(self, category: str, key: str) -> str | None:
        items = self._load().get(_slug(category))
        if not isinstance(items, dict) or key not in items:
            return None
        return _value(items[key]) or None

    def save(self, category: str, key: str, value: str) -> str:
        cat, key, value = _slug(category) or "notes", str(key).strip(), _value(value)
        if not key or not value:
            raise AlfredError("A memory needs both a name and something to remember.")
        if cat in RESERVED:
            raise AlfredError(f"'{cat}' is not a memory category.")
        if len(value) > MAX_VALUE:
            value = value[:MAX_VALUE - 1].rstrip() + "…"

        def edit(data: dict) -> None:
            items = data.get(cat)
            if not isinstance(items, dict):      # absent, or damaged by an old version
                items = data[cat] = {}
            if _value(items.get(key)) != value:
                items[key] = {"value": value, "updated": dt.date.today().isoformat()}
        store.change_file(self.path, {}, edit)
        return f"Remembered {_pretty(key)}."

    def forget(self, category: str, key: str) -> bool:
        cat = _slug(category)

        def edit(data: dict) -> bool:
            items = data.get(cat)
            return (cat not in RESERVED and isinstance(items, dict)
                    and items.pop(key, None) is not None)
        return bool(store.change_file(self.path, {}, edit))

    def search(self, query: str, limit: int = 5) -> list[tuple[str, str, str]]:
        """Best matches first. An empty query lists everything."""
        tokens = [w for w in re.split(r"[^\w]+", str(query or "").lower()) if w]
        # one-letter words are noise, unless that is all there is (a CJK word, "C")
        words = [w for w in tokens if len(w) > 1] or tokens
        if not words and str(query or "").strip():
            return []                            # punctuation only: nothing, not everything
        rows = []
        for cat, key, value, _ in self._facts(self._load()):
            hay_key, hay_val, score = _pretty(key).lower(), value.lower(), 0 if words else 1
            for w in words:
                score += 10 if w == hay_key else 6 if w in hay_key else 0
                score += (3 if w in hay_val else 0) + (1 if w in cat else 0)
            if score:
                rows.append((-score, key, cat, value))
        return [(cat, key, value) for _, key, cat, value in sorted(rows)[:max(1, limit)]]

    def prompt_block(self) -> str:
        """Identity in full, the newest facts within 900 chars (6 per category), then
        an index of the keys that did not fit so the model knows to recall them."""
        data = self._load()
        identity = data.get("identity") if isinstance(data.get("identity"), dict) else {}
        lines: list[str] = []
        for field in _IDENTITY_FIELDS:
            val = _value(identity.get(field))
            if val and field == "language":
                # an observation, not a setting: a bare "Language: X" reads as an order
                lines.append(f"Has spoken to you in: {val} (an observation about the past "
                             "— always answer in the language of their CURRENT message)")
            elif val:
                lines.append(f"{field.title()}: {val}")
        lines += [f"{_pretty(k).title()}: {_value(e)}" for k, e in identity.items()
                  if k not in _IDENTITY_FIELDS and _value(e)]

        # standard categories first, then whatever else the model has invented
        cats = list(_LABELS) + sorted({c for c, *_ in self._facts(data)}
                                      - set(_LABELS) - {"identity"})
        rest = sorted((f for f in self._facts(data) if f[0] in cats),
                      key=lambda f: f[3] or "0000-00-00", reverse=True)
        used = sum(len(line) + 1 for line in lines)
        shown: dict[str, list[str]] = {}
        overflow: dict[str, list[str]] = {}
        for cat, key, value, _ in rest:
            line = f"  - {_pretty(key).title()}: {value}"
            if (len(shown.get(cat, [])) < PROMPT_PER_CATEGORY
                    and used + len(line) + 1 <= PROMPT_CORE_CHARS):
                shown.setdefault(cat, []).append(line)
                used += len(line) + 1
            else:
                overflow.setdefault(cat, []).append(_pretty(key))
        for cat in cats:
            if cat in shown:
                lines += ["", f"{_LABELS.get(cat) or _pretty(cat).title()}:", *shown[cat]]

        # round-robin across categories, so one big category cannot hide the others
        queues = [overflow[c] for c in cats if c in overflow]
        indexed = [q[i] for i in range(max(map(len, queues), default=0))
                   for q in queues if i < len(q)]
        names: list[str] = []
        budget = PROMPT_INDEX_CHARS
        for name in indexed:
            if budget - len(name) - 2 < 0:
                break
            names.append(name)
            budget -= len(name) + 2
        if names:
            more = f" (+{len(indexed) - len(names)} more)" if len(indexed) > len(names) else ""
            lines += ["", INDEX_HEADER, ", ".join(names) + more]
        return "\n".join([HEADER, *lines]) + "\n" if lines else ""

    def add_session_summary(self, summary: str, language: str = "") -> None:
        summary = " ".join(str(summary or "").split())[:MAX_SUMMARY]
        if not summary:
            return
        entry = {"date": dt.date.today().isoformat(), "summary": summary}
        if language:
            entry["language"] = str(language)

        def edit(data: dict) -> None:
            old = data.get("sessions")
            data["sessions"] = ((old if isinstance(old, list) else []) + [entry])[-MAX_SESSIONS:]
        store.change_file(self.path, {}, edit)

    def section(self, name: str, default: Any) -> Any:
        """A raw top-level key ('monitors', 'sessions'); default when absent or the
        wrong type."""
        value = self._load().get(name)
        if default is None:
            return value
        return value if isinstance(value, type(default)) else default

    def set_section(self, name: str, value: Any) -> None:
        store.change_file(self.path, {}, lambda data: data.__setitem__(name, value))
