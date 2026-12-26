"""Air quality, UV, chance of rain, sunrise and sunset, from open-meteo.com (free, no key)."""
from __future__ import annotations

import requests

from core.cache import get_cache

_AQI = ((50, "good"), (100, "moderate"), (150, "unhealthy for sensitive people"), (200, "unhealthy"), (300, "very unhealthy"))


def _get(host: str, path: str, **params) -> dict:
    cache = get_cache()
    key = cache.build_key("open-meteo", host=host, **params)
    data = cache.get(key)
    if data is None:
        resp = requests.get(f"https://{host}.open-meteo.com/v1/{path}", params=params, timeout=8)
        resp.raise_for_status()
        data = resp.json()
        cache.set(key, data, ttl=900)
    return data


def air_quality(parameters: dict) -> str:
    city = str((parameters or {}).get("city") or "").strip()
    if not city:
        return "For which city?"
    try:
        # The search wants the bare name, not "Pune, India".
        found = _get("geocoding-api", "search", name=city.split(",")[0].strip(), count=1).get("results")
        if not found:
            return f"I could not find '{city}'."
        at = {"latitude": found[0]["latitude"], "longitude": found[0]["longitude"], "timezone": "auto"}
        air = _get("air-quality-api", "air-quality", current="us_aqi,pm2_5", **at)["current"]
        day = _get("api", "forecast", daily="sunrise,sunset,uv_index_max,precipitation_probability_max", forecast_days=1, **at)["daily"]
    except (requests.RequestException, ValueError, KeyError):
        return "The weather service is not answering just now."
    parts = []
    if air.get("us_aqi") is not None:
        aqi = air["us_aqi"]
        word = next((w for top, w in _AQI if aqi <= top), "hazardous")
        parts.append(f"air quality index {aqi:.0f}, {word} (PM2.5 {air.get('pm2_5')} µg/m³)")
    if day["uv_index_max"][0] is not None:
        parts.append(f"highest UV index {day['uv_index_max'][0]:.0f}")
    if day["precipitation_probability_max"][0] is not None:
        parts.append(f"{day['precipitation_probability_max'][0]}% chance of rain")
    parts.append(f"sunrise {day['sunrise'][0][-5:]}, sunset {day['sunset'][0][-5:]}")
    return f"{found[0]['name']}, {found[0].get('country', '')} today: " + "; ".join(parts) + "."


TOOL = {
    "name": "air_quality",
    "description": "Today's air quality, UV index, chance of rain, sunrise and sunset in a city: 'how is the air', 'when is sunset', 'do I need an umbrella or sunscreen'.",
    "parameters": {"type": "OBJECT", "properties": {
        "city": {"type": "STRING", "description": "The user's own city when none is named."},
    }, "required": ["city"]},
    "handler": air_quality,
}
