"""Distance and driving time by road, from OpenStreetMap data (Nominatim and OSRM: free, no key, no live traffic)."""
from __future__ import annotations

import requests

from core.cache import get_cache

_HEADERS = {"User-Agent": "ALFRED-desktop-assistant"}


def _get(url: str, params: dict):
    cache = get_cache()
    key = cache.build_key("osm", url=url, **params)
    data = cache.get(key)
    if data is None:
        resp = requests.get(url, params=params, headers=_HEADERS, timeout=10)
        resp.raise_for_status()
        data = resp.json()
        cache.set(key, data, ttl=86400)
    return data


def _place(text: str) -> dict:
    hits = _get("https://nominatim.openstreetmap.org/search", {"q": text, "format": "jsonv2", "limit": 1})
    if not hits:
        raise LookupError(text)
    return hits[0]


def _span(seconds: float) -> str:
    h, m = divmod(round(seconds / 60), 60)
    return f"{h} h {m} min" if h else f"{m} min"


def travel_time(parameters: dict) -> str:
    p = parameters or {}
    start, end = str(p.get("start") or "").strip(), str(p.get("end") or "").strip()
    if not start or not end:
        return "From where to where?"
    try:
        a, b = _place(start), _place(end)
        points = f"{a['lon']},{a['lat']};{b['lon']},{b['lat']}"
        found = _get(f"https://router.project-osrm.org/route/v1/driving/{points}", {"overview": "false"})
    except LookupError as e:
        return f"I could not find '{e}' on the map. A nearby town or a fuller address may help."
    except requests.HTTPError as e:
        # The router answers 400 when no road joins the two places.
        return "I found no road between them." if e.response.status_code == 400 else "The map service is not answering just now."
    except (requests.RequestException, ValueError):
        return "The map service is not answering just now."
    # The router starts from the nearest road, even one across an ocean.
    routes = found.get("routes")
    if not routes or any(w["distance"] > 5000 for w in found["waypoints"]):
        return "I found no road between them."
    return (f"{routes[0]['distance'] / 1000:,.0f} km, about {_span(routes[0]['duration'])} by car on clear roads; live traffic "
            f"is not included. From: {a['display_name']}. To: {b['display_name']}.")


TOOL = {
    "name": "travel_time",
    "description": (
        "Road distance and driving time between two places: 'how long to drive from Pune to Goa', 'how far is the "
        "airport'. Without live traffic. If the start is not said or known, ask."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "start": {"type": "STRING", "description": "Place or address with its city."},
        "end": {"type": "STRING", "description": "Place or address with its city."},
    }, "required": ["start", "end"]},
    "handler": travel_time,
}
