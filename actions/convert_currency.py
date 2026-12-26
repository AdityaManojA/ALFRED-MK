"""Currency conversion at the day's rate (open.er-api.com: free, no key, about 160 currencies)."""
from __future__ import annotations

import requests

from core.cache import get_cache


def _rates(base: str) -> dict:
    cache = get_cache()
    key = cache.build_key("fx", base=base)
    data = cache.get(key)
    if not data:
        resp = requests.get(f"https://open.er-api.com/v6/latest/{base}", timeout=8)
        data = resp.json()
        if data.get("result") != "success":
            raise ValueError(f"no rates for {base}")
        cache.set(key, data, ttl=3600)
    return data


def convert_currency(parameters: dict) -> str:
    p = parameters or {}
    src = str(p.get("from_currency") or "").strip().upper()
    targets = p.get("to_currencies") or []
    if isinstance(targets, str):
        targets = targets.split(",")
    targets = [str(t).strip().upper() for t in targets if str(t).strip()]
    try:
        amount = float(str(p.get("amount") or 1).replace(",", ""))
    except ValueError:
        return "What amount should I convert?"
    # The code goes into a URL, so only three plain letters are accepted.
    if not targets or not all(len(c) == 3 and c.isascii() and c.isalpha() for c in [src, *targets]):
        return "I need three-letter currency codes, such as AED and INR."
    try:
        data = _rates(src)
    except (requests.RequestException, ValueError) as e:
        return f"I could not get the exchange rates: {e}"
    parts = [f"{amount * data['rates'][t]:,.2f} {t}" for t in targets if t in data["rates"]]
    missing = [t for t in targets if t not in data["rates"]]
    out = f"{amount:,.2f} {src} = {', '.join(parts)}" if parts else ""
    if missing:
        out += f" No rate for {', '.join(missing)}."
    day = str(data.get("time_last_update_utc", ""))[:16]
    return f"{out} (mid-market rate of {day}; banks and cards charge a little more)"


TOOL = {
    "name": "convert_currency",
    "description": "Converts money between currencies at today's rate, e.g. '200 dirhams in rupees'.",
    "parameters": {"type": "OBJECT", "properties": {
        "amount": {"type": "NUMBER", "description": "Default 1."},
        "from_currency": {"type": "STRING", "description": "ISO code, e.g. AED."},
        "to_currencies": {"type": "ARRAY", "items": {"type": "STRING"}, "description": "ISO codes, e.g. ['INR']."},
    }, "required": ["from_currency", "to_currencies"]},
    "handler": convert_currency,
}
