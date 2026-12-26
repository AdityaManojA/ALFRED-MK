from __future__ import annotations

import pytest

import alfred.tools.outdoors as outdoors
from alfred import net

TOOLS = ("weather_report", "air_quality", "travel_time", "network_tools", "quick_translate")
PARIS = {"results": [
    {"name": "Paris", "country": "France", "country_code": "FR", "admin1": "Ile-de-France",
     "latitude": 48.85, "longitude": 2.35},
    {"name": "Paris", "country": "United States", "country_code": "US", "admin1": "Texas",
     "latitude": 33.66, "longitude": -95.55},
]}
FORECAST = {
    "current": {"temperature_2m": 27.4, "apparent_temperature": 29.1, "weather_code": 2,
                "wind_speed_10m": 9.2, "relative_humidity_2m": 40},
    "daily": {"temperature_2m_max": [31.2], "temperature_2m_min": [19.4],
              "precipitation_probability_max": [20], "uv_index_max": [7.6],
              "sunrise": ["2026-12-26T07:02"], "sunset": ["2026-12-26T18:05"]},
}
AIR = {"current": {"us_aqi": 112, "pm2_5": 40.1}}


def _params(fake_http, part: str) -> list[dict]:
    return [kw["params"] for _, url, kw in fake_http.calls if part in url]


@pytest.fixture
def meteo(fake_http):
    fake_http.on("geocoding-api.open-meteo.com/v1/search", json=PARIS)
    fake_http.on("api.open-meteo.com/v1/forecast", json=FORECAST)
    fake_http.on("air-quality-api.open-meteo.com/v1/air-quality", json=AIR)
    return fake_http


def test_schemas_match_legacy(assert_matches_legacy):
    for name in TOOLS:
        assert_matches_legacy(name)


def test_weather_reports_real_data_and_caches(call_tool, meteo):
    out = call_tool("weather_report", city="Paris")
    assert out == ("Paris, France: 27 degrees Celsius and partly cloudy, feels like 29. "
                   "Today: high 31, low 19, 20% chance of rain. Wind 9 km/h, humidity 40%.")
    assert call_tool("weather_report", city="Paris") == out
    assert len(meteo.calls) == 2                        # geocode + forecast, then the cache
    assert _params(meteo, "forecast")[0]["latitude"] == 48.85


def test_weather_picks_the_region_named_after_the_comma(call_tool, meteo):
    assert call_tool("weather_report", city="Paris, Texas").startswith("Paris, United States:")
    assert _params(meteo, "geocoding")[0]["name"] == "Paris"
    assert _params(meteo, "forecast")[0]["latitude"] == 33.66


def test_weather_city_falls_back_to_config_then_memory(call_tool, ctx, meteo, services):
    assert call_tool("weather_report", city="here") == "For which city?"
    assert meteo.calls == []

    class Memory:
        def get(self, category: str, key: str) -> str | None:
            return "Lyon" if (category, key) == ("identity", "city") else None
    services.memory = Memory()
    call_tool("weather_report", city="here")
    assert _params(meteo, "geocoding")[-1]["name"] == "Lyon"
    ctx.config.set("city", "Nice")
    call_tool("weather_report", city="my city")
    assert _params(meteo, "geocoding")[-1]["name"] == "Nice"


def test_weather_failures_are_sentences(call_tool, fake_http):
    fake_http.on("open-meteo.com", error=ConnectionError())
    assert call_tool("weather_report", city="Paris") == \
        "I could not reach geocoding-api.open-meteo.com."
    fake_http.on("geocoding-api", json={"generationtime_ms": 0.4})
    assert call_tool("weather_report", city="Atlantis") == "I could not find 'Atlantis'."
    fake_http.on("geocoding-api", json=PARIS)
    fake_http.on("api.open-meteo.com/v1/forecast", status=503)
    assert call_tool("weather_report", city="Paris") == "api.open-meteo.com answered 503."
    fake_http.on("api.open-meteo.com/v1/forecast", json={"current": {}, "daily": None})
    assert "no reading" in call_tool("weather_report", city="Paris")


def test_air_quality_sentence_and_cache(call_tool, meteo):
    out = call_tool("air_quality", city="Paris")
    assert out == ("Paris, France today: air quality index 112, unhealthy for sensitive people "
                   "(PM2.5 40.1 µg/m³); highest UV index 8; 20% chance of rain; "
                   "sunrise 07:02; sunset 18:05.")
    assert call_tool("air_quality", city="Paris") == out
    assert len(meteo.calls) == 3


@pytest.mark.parametrize("aqi, word", [(12, "good"), (100, "moderate"), (180, "unhealthy"),
                                       (250, "very unhealthy"), (420, "hazardous")])
def test_air_quality_wording(call_tool, meteo, aqi, word):
    meteo.on("air-quality-api", json={"current": {"us_aqi": aqi, "pm2_5": None}})
    assert f"air quality index {aqi}, {word};" in call_tool("air_quality", city="Paris")


def test_air_quality_survives_null_sunrise_and_outage(call_tool, meteo):
    meteo.on("api.open-meteo.com/v1/forecast", json={"daily": {
        "sunrise": [None], "sunset": None, "uv_index_max": [None],
        "precipitation_probability_max": []}})
    assert call_tool("air_quality", city="Paris") == \
        "Paris, France today: air quality index 112, unhealthy for sensitive people " \
        "(PM2.5 40.1 µg/m³)."
    meteo.on("air-quality-api", error=TimeoutError())
    assert call_tool("air_quality", city="Paris, Texas") == \
        "I could not reach air-quality-api.open-meteo.com."


PUNE = [{"lat": "18.52", "lon": "73.85", "display_name": "Pune, Maharashtra, India"}]
GOA = [{"lat": "15.49", "lon": "73.82", "display_name": "Panaji, Goa, India"}]
ROUTE = {"routes": [{"distance": 443200.0, "duration": 28920.0}],
         "waypoints": [{"distance": 12.0}, {"distance": 40.5}]}


class _Maps:
    """Nominatim answers by the q parameter, which the URL-only fake cannot see."""
    def __init__(self, route=ROUTE, route_status: int = 200) -> None:
        self.calls: list[tuple[str, dict]] = []
        self.route, self.route_status = route, route_status

    def request(self, method: str, url: str, **kw) -> net.Response:
        import json
        self.calls.append((url, kw))
        if "nominatim" in url:
            q = kw["params"]["q"].lower()
            body = PUNE if "pune" in q else GOA if "goa" in q else []
        else:
            body = self.route
        return net.Response(self.route_status if "osrm" in url else 200, json.dumps(body))


def test_travel_time_happy_path_cache_and_user_agent(call_tool):
    maps = _Maps()
    net.use(maps)
    out = call_tool("travel_time", start="Pune", end="Goa")
    assert out == ("443 km, about 8 h 2 min by car on clear roads; live traffic is not "
                   "included. From: Pune, Maharashtra, India. To: Panaji, Goa, India.")
    assert maps.calls[2][0].endswith("/driving/73.85,18.52;73.82,15.49")
    assert all(kw["headers"]["User-Agent"] == net.UA for _, kw in maps.calls)
    assert call_tool("travel_time", start="Pune", end="Goa") == out
    assert len(maps.calls) == 3


def test_travel_time_unknown_place_and_no_road(call_tool):
    net.use(_Maps())
    assert call_tool("travel_time", start="Pune", end="Narnia").startswith(
        "I could not find 'Narnia' on the map.")
    far = {"routes": ROUTE["routes"], "waypoints": [{"distance": 12.0}, {"distance": 900000.0}]}
    for maps in (_Maps(route=far), _Maps(route={"routes": []}), _Maps(route_status=400)):
        outdoors.cache.clear()
        net.use(maps)
        assert call_tool("travel_time", start="Pune", end="Goa") == \
            "I found no road between them."


def test_travel_time_outage_sentences(call_tool, fake_http):
    fake_http.on("nominatim.openstreetmap.org", error=ConnectionError())
    assert call_tool("travel_time", start="Pune", end="Goa") == \
        "I could not reach nominatim.openstreetmap.org."
    fake_http.on("nominatim.openstreetmap.org", status=503)
    assert call_tool("travel_time", start="Pune", end="Goa") == outdoors._MAP_DOWN
    net.use(_Maps(route={"routes": [{"distance": None}]}))
    assert call_tool("travel_time", start="Pune", end="Goa") == outdoors._MAP_DOWN


PING = """PING example.com (93.184.216.34): 56 data bytes
--- example.com ping statistics ---
3 packets transmitted, 3 packets received, 0.0% packet loss
round-trip min/avg/max/stddev = 11.2/14.5/19.9/3.1 ms
"""


def test_ping_uses_a_fixed_argv(call_tool, fake_proc, monkeypatch):
    monkeypatch.setattr(outdoors.sys, "platform", "darwin")
    fake_proc.on("ping", out=PING)
    assert call_tool("network_tools", action="ping", host="example.com", count=3) == \
        "Ping to example.com: average 14.5 milliseconds, 0% packet loss."
    assert fake_proc.calls == [["ping", "-c", "3", "example.com"]]
    call_tool("network_tools", action="ping", count=5000)
    assert fake_proc.calls[-1] == ["ping", "-c", "10", "8.8.8.8"]     # default host, capped
    monkeypatch.setattr(outdoors.sys, "platform", "win32")
    fake_proc.on("ping", out="Minimum = 9ms, Maximum = 14ms, Average = 11ms\n(0% loss)")
    assert call_tool("network_tools", action="ping", host="1.1.1.1") == \
        "Ping to 1.1.1.1: average 11 milliseconds, 0% packet loss."
    assert fake_proc.calls[-1] == ["ping", "-n", "4", "1.1.1.1"]


@pytest.mark.parametrize("host", ["example.com; rm -rf ~", "$(reboot)", "-f", "a b", "a|b",
                                  "`id`", "host&", "x" * 300])
def test_ping_rejects_unsafe_hosts(call_tool, fake_proc, host):
    assert call_tool("network_tools", action="ping", host=host) == \
        "That is not a host name or address I can ping."
    assert fake_proc.calls == []


def test_ping_failures_are_sentences(call_tool, fake_proc):
    fake_proc.on("ping", out="3 packets transmitted, 0 packets received, 100.0% packet loss",
                 code=2)
    assert call_tool("network_tools", action="ping", host="10.0.0.9") == \
        "10.0.0.9 did not answer the ping."
    fake_proc.on("ping", code=127, err="not found")
    assert call_tool("network_tools", action="ping") == "The ping program is not installed here."


def test_get_ip_and_fallback(call_tool, fake_http, monkeypatch):
    monkeypatch.setattr(outdoors, "_local_ip", lambda: "192.168.1.20")
    fake_http.on("api.ipify.org", error=ConnectionError())
    fake_http.on("checkip.amazonaws.com", text="203.0.113.7\n")
    assert call_tool("network_tools", action="whats my ip") == \
        "Local IP: 192.168.1.20. Public IP: 203.0.113.7."
    fake_http.on("checkip.amazonaws.com", text="<html>captive portal</html>")
    assert call_tool("network_tools", action="get_ip").endswith("Public IP: unavailable.")


def test_speed_test_is_a_timed_download(call_tool, fake_http, monkeypatch):
    ticks = iter([100.0, 104.0])
    monkeypatch.setattr(outdoors.time, "monotonic", lambda: next(ticks))
    fake_http.on("speed.cloudflare.com/__down", content=b"x" * 10_000_000)
    assert call_tool("network_tools", action="speed_test") == \
        ("Download speed is about 20 megabits per second, timed on a 10 megabyte download. "
         "Upload speed is not measured.")
    assert fake_http.calls[0][2]["params"] == {"bytes": 10_000_000}
    fake_http.on("speed.cloudflare.com", error=TimeoutError())
    monkeypatch.setattr(outdoors.time, "monotonic", lambda: 0.0)
    assert call_tool("network_tools", action="speedtest") == \
        "I could not reach speed.cloudflare.com."


def test_connections_and_unknown_action(call_tool, fake_proc, fake_http):
    assert "not supported" in call_tool("network_tools", action="connections")
    assert call_tool("network_tools", action="traceroute").startswith("Unknown action.")
    assert fake_proc.calls == [] and fake_http.calls == []


def test_translate_makes_one_llm_call(call_tool, fake_llm, services):
    fake_llm.replies = ["  Bonjour le monde  "]
    assert call_tool("quick_translate", text="Hello world", target_lang="fr",
                     source_lang="english") == "In French: Bonjour le monde"
    assert len(fake_llm.prompts) == 1
    assert fake_llm.prompts[0].startswith("Translate the following text from English to French.")
    assert fake_llm.prompts[0].endswith("\n\nHello world")
    assert call_tool("quick_translate", text="Hello", target_lang="klingon") == \
        "I could not translate that to Klingon just now."
    services.llm = None
    assert call_tool("quick_translate", text="Hello", target_lang="fr") == \
        "Llm is not available right now."
