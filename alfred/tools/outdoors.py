"""Weather, air quality, driving time, network checks and translation."""
from __future__ import annotations

import re
import socket
import sys
import time

from alfred import cache, net, proc
from alfred.tools import I, S, ToolContext, ToolError, arg_int, arg_str, tool

_HERE = ("", "here", "home", "my city", "my location", "current", "current location", "local")
_SKY = {
    0: "clear", 1: "mostly clear", 2: "partly cloudy", 3: "overcast", 45: "foggy", 48: "foggy",
    51: "light drizzle", 53: "drizzle", 55: "heavy drizzle", 56: "freezing drizzle",
    57: "freezing drizzle", 61: "light rain", 63: "rain", 65: "heavy rain",
    66: "freezing rain", 67: "freezing rain", 71: "light snow", 73: "snow", 75: "heavy snow",
    77: "snow grains", 80: "light showers", 81: "showers", 82: "violent showers",
    85: "snow showers", 86: "heavy snow showers", 95: "thunderstorm",
    96: "thunderstorm with hail", 99: "thunderstorm with hail",
}
_AQI = ((50, "good"), (100, "moderate"), (150, "unhealthy for sensitive people"),
        (200, "unhealthy"), (300, "very unhealthy"))


def _meteo(host: str, path: str, **params: object) -> dict:
    k = cache.key("weather", host=host, **params)
    data = cache.get(k)
    if data is None:
        data = net.get_json(f"https://{host}.open-meteo.com/v1/{path}", params=params, timeout=8)
        if not isinstance(data, dict):
            raise ToolError("The weather service sent an answer I could not read.")
        cache.put(k, data, 900)
    return data


def _city(args: dict, ctx: ToolContext) -> str:
    """The city named, else the configured one, else the one in memory."""
    city = arg_str(args, "city")
    if city.lower() not in _HERE:
        return city
    for key in ("city", "default_city"):
        value = str(ctx.config.get(key, "") or "").strip()
        if value:
            return value
    memory = getattr(ctx.services, "memory", None)
    value = str(memory.get("identity", "city") or "").strip() if memory else ""
    if not value:
        raise ToolError("For which city?")
    return value


def _locate(city: str) -> tuple[dict, str]:
    """(coordinates for the forecast calls, 'Name, Country')."""
    name, _, rest = city.partition(",")
    hits = _meteo("geocoding-api", "search", name=name.strip(), count=10).get("results") or []
    if not hits:
        raise ToolError(f"I could not find '{city}'.")
    # shortcut: "Paris, Texas" matches a full region or country name or a country code, not
    # a state abbreviation such as "TX"; those fall back to the best-known place of the name.
    want = rest.strip().lower()
    hit = next((h for h in hits if want and want in (
        str(h.get(k, "")).lower() for k in ("admin1", "country", "country_code"))), hits[0])
    place = ", ".join(str(hit[k]) for k in ("name", "country") if hit.get(k))
    return {"latitude": hit["latitude"], "longitude": hit["longitude"], "timezone": "auto"}, place


def _first(day: dict, key: str) -> object:
    """Today's value of a daily series, or None: the service sends null or [] at times."""
    values = day.get(key)
    return values[0] if isinstance(values, list) and values else None


@tool(
    name="weather_report",
    description="The real weather now and today's forecast for a city: temperature, feels "
                "like, sky, high and low, chance of rain, wind. Use it for any weather "
                "question; never guess the weather.",
    params={"city": S("City name. The user's own city when none is named.")},
    required=["city"],
)
def weather_report(args: dict, ctx: ToolContext) -> str:
    at, place = _locate(_city(args, ctx))
    data = _meteo(
        "api", "forecast", forecast_days=1,
        current="temperature_2m,apparent_temperature,weather_code,wind_speed_10m,"
                "relative_humidity_2m",
        daily="temperature_2m_max,temperature_2m_min,precipitation_probability_max", **at)
    now, day = data.get("current") or {}, data.get("daily") or {}
    if now.get("temperature_2m") is None:
        raise ToolError("The weather service has no reading for that place just now.")
    text = f"{place}: {now['temperature_2m']:.0f} degrees Celsius"
    if now.get("weather_code") in _SKY:
        text += f" and {_SKY[now['weather_code']]}"
    if now.get("apparent_temperature") is not None:
        text += f", feels like {now['apparent_temperature']:.0f}"
    parts = []
    high, low = _first(day, "temperature_2m_max"), _first(day, "temperature_2m_min")
    if high is not None and low is not None:
        parts.append(f"high {high:.0f}, low {low:.0f}")
    rain = _first(day, "precipitation_probability_max")
    if rain is not None:
        parts.append(f"{rain:.0f}% chance of rain")
    if parts:
        text += ". Today: " + ", ".join(parts)
    if now.get("wind_speed_10m") is not None:
        text += f". Wind {now['wind_speed_10m']:.0f} km/h"
    if now.get("relative_humidity_2m") is not None:
        text += f", humidity {now['relative_humidity_2m']:.0f}%"
    return text + "."


@tool(
    name="air_quality",
    description="Today's air quality, UV index, chance of rain, sunrise and sunset in a "
                "city: 'how is the air', 'when is sunset', 'do I need an umbrella or "
                "sunscreen'.",
    params={"city": S("The user's own city when none is named.")},
    required=["city"],
)
def air_quality(args: dict, ctx: ToolContext) -> str:
    at, place = _locate(_city(args, ctx))
    air = _meteo("air-quality-api", "air-quality", current="us_aqi,pm2_5", **at).get("current")
    day = _meteo("api", "forecast", forecast_days=1, **at,
                 daily="sunrise,sunset,uv_index_max,precipitation_probability_max").get("daily")
    air, day = air or {}, day or {}
    parts = []
    aqi = air.get("us_aqi")
    if aqi is not None:
        word = next((w for top, w in _AQI if aqi <= top), "hazardous")
        fine = f" (PM2.5 {air['pm2_5']} µg/m³)" if air.get("pm2_5") is not None else ""
        parts.append(f"air quality index {aqi:.0f}, {word}{fine}")
    uv, rain = _first(day, "uv_index_max"), _first(day, "precipitation_probability_max")
    if uv is not None:
        parts.append(f"highest UV index {uv:.0f}")
    if rain is not None:
        parts.append(f"{rain:.0f}% chance of rain")
    # no sunrise or sunset in polar summer and winter: the service sends null
    parts += [f"{k} {str(_first(day, k))[-5:]}" for k in ("sunrise", "sunset") if _first(day, k)]
    if not parts:
        raise ToolError("The weather service has no readings for that place just now.")
    return f"{place} today: " + "; ".join(parts) + "."


_MAP_DOWN = "The map service is not answering just now."


def _osm(url: str, **params: object) -> object:
    k = cache.key("osm", url=url, **params)
    data = cache.get(k)
    if data is None:
        reply = net.request("GET", url, params=params, headers={"User-Agent": net.UA}, timeout=10)
        if reply.status == 400:      # the router's answer when no road joins the two places
            raise ToolError("I found no road between them.")
        try:
            data = reply.json() if reply.status < 400 else None
        except ValueError:
            data = None
        if data is None:
            raise ToolError(_MAP_DOWN)
        cache.put(k, data, 86400)
    return data


def _place(text: str) -> dict:
    hits = _osm("https://nominatim.openstreetmap.org/search", q=text, format="jsonv2", limit=1)
    if not isinstance(hits, list) or not hits:
        raise ToolError(f"I could not find '{text}' on the map. A nearby town or a fuller "
                        "address may help.")
    return hits[0]


@tool(
    name="travel_time",
    description="Road distance and driving time between two places: 'how long to drive from "
                "Pune to Goa', 'how far is the airport'. Without live traffic. If the start "
                "is not said or known, ask.",
    params={"start": S("Place or address with its city."),
            "end": S("Place or address with its city.")},
    required=["start", "end"],
)
def travel_time(args: dict, ctx: ToolContext) -> str:
    a, b = _place(arg_str(args, "start")), _place(arg_str(args, "end"))
    try:
        found = _osm("https://router.project-osrm.org/route/v1/driving/"
                     f"{float(a['lon'])},{float(a['lat'])};{float(b['lon'])},{float(b['lat'])}",
                     overview="false")
        route = (found.get("routes") or [None])[0]
        # The router starts from the nearest road, even one across an ocean.
        if not route or any(w.get("distance", 0) > 5000 for w in found.get("waypoints") or []):
            return "I found no road between them."
        h, m = divmod(round(route["duration"] / 60), 60)
        km = route["distance"] / 1000
    except (KeyError, TypeError, ValueError, AttributeError):
        raise ToolError(_MAP_DOWN) from None
    span = f"{h} h {m} min" if h else f"{m} min"
    return (f"{km:,.0f} km, about {span} by car on clear roads; live traffic is not "
            f"included. From: {a.get('display_name', '')}. To: {b.get('display_name', '')}.")


_ACTIONS = {"ip": "get_ip", "my_ip": "get_ip", "whats_my_ip": "get_ip", "speedtest": "speed_test",
            "speed": "speed_test", "active_connections": "connections",
            "who_is_connected": "connections"}
_HOST = re.compile(r"[A-Za-z0-9][A-Za-z0-9.:-]{0,252}")    # no leading '-': never an option
_SPEED_BYTES = 10_000_000


def _local_ip() -> str:
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            s.connect(("8.8.8.8", 80))      # UDP connect sends nothing; it only picks the route
            return s.getsockname()[0]
    except OSError:
        return "unavailable"


def _public_ip() -> str:
    for url in ("https://api.ipify.org", "https://checkip.amazonaws.com"):
        try:
            ip = net.get_text(url, timeout=5).strip()
        except net.NetError:
            continue
        if _HOST.fullmatch(ip):
            return ip
    return "unavailable"


def _ping(host: str, count: int) -> str:
    if not _HOST.fullmatch(host):
        raise ToolError("That is not a host name or address I can ping.")
    count = min(max(count, 1), 10)
    out = proc.run(["ping", "-n" if sys.platform == "win32" else "-c", str(count), host],
                   timeout=20)
    if out.code == 127:
        raise ToolError("The ping program is not installed here.")
    avg = (re.search(r"Average\s*=\s*(\d+)\s*ms", out.out)
           or re.search(r"min/avg/max.*?=\s*[\d.]+/([\d.]+)/", out.out))
    loss = re.search(r"([\d.]+)%\s*(?:packet\s*)?loss", out.out)
    if not avg:
        return f"{host} did not answer the ping."
    return (f"Ping to {host}: average {float(avg.group(1)):g} milliseconds"
            + (f", {float(loss.group(1)):g}% packet loss." if loss else "."))


@tool(
    name="network_tools",
    description="Network checks: this computer's local and public IP address, a download "
                "speed test, or a ping to a host.",
    params={
        "action": S("get_ip | speed_test | ping | connections"),
        "host": S("Hostname or IP to ping (default: 8.8.8.8)."),
        "count": I("Number of ping packets to send (default: 4)."),
    },
    required=["action"],
    timeout_s=45.0,
)
def network_tools(args: dict, ctx: ToolContext) -> str:
    action = arg_str(args, "action").lower().replace(" ", "_").replace("-", "_")
    action = _ACTIONS.get(action, action)
    if action == "get_ip":
        return f"Local IP: {_local_ip()}. Public IP: {_public_ip()}."
    if action == "ping":
        return _ping(arg_str(args, "host") or "8.8.8.8", arg_int(args, "count", 4))
    if action == "speed_test":
        started = time.monotonic()
        size = len(net.get_bytes("https://speed.cloudflare.com/__down",
                                 params={"bytes": _SPEED_BYTES}, timeout=20,
                                 max_bytes=2 * _SPEED_BYTES))
        mbps = size * 8 / max(time.monotonic() - started, 1e-3) / 1e6
        if not size:
            raise ToolError("The speed test server sent nothing.")
        return (f"Download speed is about {mbps:,.0f} megabits per second, timed on a "
                f"{size / 1e6:.0f} megabyte download. Upload speed is not measured.")
    if action == "connections":
        return "Listing active network connections is not supported on this system."
    raise ToolError("Unknown action. Use get_ip, speed_test, ping or connections.")


_LANGS = {"en": "English", "fr": "French", "de": "German", "es": "Spanish", "it": "Italian",
          "pt": "Portuguese", "ru": "Russian", "ja": "Japanese", "zh": "Chinese (Simplified)",
          "ko": "Korean", "ar": "Arabic", "hi": "Hindi", "tr": "Turkish", "nl": "Dutch",
          "pl": "Polish", "sv": "Swedish", "ta": "Tamil", "te": "Telugu", "mr": "Marathi"}


def _lang(raw: str) -> str:
    return _LANGS.get(raw.lower(), raw.title())


@tool(
    name="quick_translate",
    description="Translates a longer or written text into another language. Accepts "
                "language names ('French') or codes ('fr').",
    params={
        "text": S("The text to translate."),
        "target_lang": S("Target language: full name ('French') or ISO code ('fr')."),
        "source_lang": S("Source language (optional). Auto-detected if omitted."),
    },
    required=["text", "target_lang"],
)
def quick_translate(args: dict, ctx: ToolContext) -> str:
    target, source = _lang(arg_str(args, "target_lang")), arg_str(args, "source_lang")
    origin = f" from {_lang(source)}" if source else ""
    out = ctx.services.need("llm").text(
        f"Translate the following text{origin} to {target}. Return ONLY the translation: no "
        f"explanation, no quotation marks, no preamble.\n\n{arg_str(args, 'text')}").strip()
    if not out:
        raise ToolError(f"I could not translate that to {target} just now.")
    return f"In {target}: {out}"
