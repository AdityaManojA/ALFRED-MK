from __future__ import annotations

import sys
import types
from pathlib import Path

import pytest

import alfred.tools.video as tv
from alfred.bus import ShowContent, VideoRequested
from alfred.platform import PlatformError
from alfred.services.video import VideoService

SEARCH_HTML = ('"videoId":"SHORTxxxxx1" "url":"/shorts/SHORTxxxxx1" '
               '"videoId":"abcdefghijk" "videoId":"abcdefghijk" "videoId":"zzzzzzzzzzz"')


class FakeVideo:
    def __init__(self) -> None:
        self.calls: list[tuple] = []

    def play(self, target, *, start_s=0.0):
        self.calls.append(("play", target, start_s))
        return f"Starting {target}."

    def command(self, action, value=0.0):
        self.calls.append((action, value))
        return f"{action} ok."


def test_schemas_match_legacy(assert_matches_legacy):
    for name in ("hud_video", "youtube_video", "netflix_pilot", "streaming_pilot"):
        assert_matches_legacy(name)


def test_hud_video_repeat_and_descriptions():
    from alfred.tools import registry
    assert registry.get("hud_video").repeat == 5
    assert registry.get("youtube_video").blocking is False
    for name in ("hud_video", "youtube_video", "netflix_pilot", "streaming_pilot"):
        assert len(registry.get(name).description) <= 400


@pytest.mark.parametrize("text, want", [
    ("2:35", (155.0, False)), ("1:02:03", (3723.0, False)), ("70", (70.0, False)),
    ("at 2 minutes 35 seconds", (155.0, False)), ("1h2m3s", (3723.0, False)),
    ("90 seconds", (90.0, False)), ("the start", (0.0, False)),
    ("back to the beginning", (0.0, False)), ("forward 30 seconds", (30.0, True)),
    ("back a minute", (-60.0, True)), ("rewind", (-10.0, True)), ("skip ahead", (10.0, True)),
    ("-15", (-15.0, True)), ("+20", (20.0, True)), ("", None), ("the good part", None),
])
def test_parse_time(text, want):
    assert tv.parse_time(text) == want


def test_hud_video_routes_to_the_service(call_tool, services):
    assert call_tool("hud_video", action="pause") == "Video is not available right now."
    services.video = v = FakeVideo()
    assert call_tool("hud_video", action="play", target="dune trailer", timestamp="2:35",
                     locus_confirmed=True) == "Starting dune trailer."
    call_tool("hud_video", action="play", target="top 10 goals")
    call_tool("hud_video", action="play")
    call_tool("hud_video", action="play", timestamp="1:00")
    call_tool("hud_video", action="seek", timestamp="forward 30 seconds")
    call_tool("hud_video", action="seek", target="jump to 70")
    call_tool("hud_video", action="seek_rel", timestamp="15")
    call_tool("hud_video", action="Query Time")
    assert v.calls == [("play", "dune trailer", 155.0), ("play", "top 10 goals", 0.0),
                       ("resume", 0.0), ("seek", 60.0), ("seek_rel", 30.0), ("seek", 70.0),
                       ("seek_rel", 15.0), ("query_time", 0.0)]
    assert call_tool("hud_video", action="seek") == \
        "What time should I jump to? Say it like 2:35."
    assert "Unknown action" in call_tool("hud_video", action="explode")


def test_hud_video_resolver_failure_is_spoken(call_tool, services, fake_bus):
    def extract(target):
        raise RuntimeError("ERROR: [generic] x: Unsupported URL")
    fake_bus.subscribe(VideoRequested, lambda e: None)
    services.video = VideoService(fake_bus, extract=extract)
    assert call_tool("hud_video", action="play", target="https://example.com/x") == \
        "I could not load that video: Unsupported URL."


def test_youtube_play_opens_first_non_short(call_tool, fake_http, fake_platform):
    fake_http.on("youtube.com/results", text=SEARCH_HTML)
    assert call_tool("youtube_video", query="lofi beats") == \
        "Opening the first YouTube result for lofi beats in the browser."
    assert fake_platform.called("open_url") == [("https://www.youtube.com/watch?v=abcdefghijk",)]
    assert fake_http.calls[0][2]["params"] == {"search_query": "lofi beats", "sp": "EgIQAQ=="}


def test_youtube_play_falls_back_to_the_search_page(call_tool, fake_http, fake_platform):
    fake_http.on("youtube.com/results", error=ConnectionError())
    assert call_tool("youtube_video", action="play", query="a & b") == \
        "I opened the YouTube search for a & b. Pick a video there."
    assert fake_platform.called("open_url") == [
        ("https://www.youtube.com/results?search_query=a+%26+b",)]
    assert call_tool("youtube_video", action="play") == "What should I play on YouTube?"
    assert call_tool("youtube_video", url="https://youtu.be/abcdefghijk") == \
        "Opening that video in the browser."
    fake_platform.answers["open_url"] = PlatformError("I could not open the browser.")
    assert call_tool("youtube_video", url="https://youtu.be/abcdefghijk") == \
        "I could not open the browser."


def test_youtube_summarize_caps_the_transcript(call_tool, fake_llm, fake_bus, monkeypatch):
    seen = []
    monkeypatch.setattr(tv, "_transcript", lambda vid: seen.append(vid) or "word " * 50_000)
    fake_llm.replies = ["It is about words."]
    assert call_tool("youtube_video", action="summarize",
                     url="https://www.youtube.com/watch?v=abcdefghijk") == "It is about words."
    assert seen == ["abcdefghijk"]
    assert len(fake_llm.prompts[0]) == len(tv._SUMMARY_PROMPT) + 80_000
    assert fake_bus.last(ShowContent).text == "It is about words."


def test_youtube_summarize_by_query_saves_and_fails_in_sentences(
        call_tool, fake_llm, fake_http, monkeypatch):
    (Path.home() / "Desktop").mkdir()
    fake_http.on("youtube.com/results", text=SEARCH_HTML)
    monkeypatch.setattr(tv, "_transcript", lambda vid: "hello there")
    fake_llm.replies = ["A greeting."]
    out = call_tool("youtube_video", action="summarize", query="greeting", save=True)
    saved = list((Path.home() / "Desktop").glob("youtube_summary_*.txt"))
    assert out == f"A greeting. Saved on the desktop as {saved[0].name}."
    assert saved[0].read_text(encoding="utf-8") == "A greeting.\n"
    assert call_tool("youtube_video", action="summarize", url="https://youtu.be/abcdefghijk") == \
        "I could not summarise that video right now."            # the model gave nothing
    assert call_tool("youtube_video", action="summarize") == \
        "Which video? Give me a YouTube link or a title."
    monkeypatch.setattr(tv, "_transcript", lambda vid: "")
    assert "no transcript" in call_tool("youtube_video", action="summarize",
                                        url="https://youtu.be/abcdefghijk")


def test_transcript_reader_uses_the_library_and_reports_failure(monkeypatch):
    snippet = types.SimpleNamespace

    class Listing(list):
        def find_transcript(self, langs):
            raise LookupError("none of those languages")

    class Track:
        def fetch(self):
            return [snippet(text="one"), snippet(text="two")]

    class Api:
        def list(self, video_id):
            if video_id == "bad":
                raise RuntimeError("TranscriptsDisabled")
            return Listing([Track()])

    monkeypatch.setitem(sys.modules, "youtube_transcript_api",
                        types.SimpleNamespace(YouTubeTranscriptApi=Api))
    assert tv._transcript("abcdefghijk") == "one two"
    with pytest.raises(tv.ToolError, match="could not get a transcript"):
        tv._transcript("bad")


def test_youtube_info_and_trending(call_tool, fake_http):
    fake_http.on("youtube.com/oembed", json={"title": "Dune", "author_name": "WB"})
    assert call_tool("youtube_video", action="get_info",
                     url="https://youtu.be/abcdefghijk") == "Dune, by WB."
    assert fake_http.calls[0][2]["params"]["url"] == "https://www.youtube.com/watch?v=abcdefghijk"
    assert "retired" in call_tool("youtube_video", action="trending", region="US")
    fake_http.on("youtube.com/oembed", status=404)
    assert "youtube.com" in call_tool("youtube_video", action="get_info",
                                      url="https://youtu.be/abcdefghijk")


def test_netflix_urls(call_tool, fake_platform):
    assert call_tool("netflix_pilot", action="open") == "Opened Netflix in the browser."
    assert call_tool("netflix_pilot", action="find", query="the crown") == \
        "Opened the Netflix search for the crown."
    assert "cannot start a title" in call_tool("netflix_pilot", action="play",
                                               title="Inception", query="ignored")
    assert call_tool("netflix_pilot", action="browse", query="Sci Fi") == \
        "Opened the Sci Fi titles on Netflix."
    call_tool("netflix_pilot", action="browse", query="westerns")
    assert [a[0] for a in fake_platform.called("open_url")] == [
        "https://www.netflix.com", "https://www.netflix.com/search?q=the+crown",
        "https://www.netflix.com/search?q=Inception",
        "https://www.netflix.com/browse/genre/1492",
        "https://www.netflix.com/search?q=westerns"]
    assert tv.genre_url("Horror").endswith("/8711") and tv.genre_url("polka") == ""
    assert len(tv.GENRE_MAP) == 8


def test_netflix_refusals_open_nothing(call_tool, fake_platform):
    assert call_tool("netflix_pilot", action="select_profile", profile="Kids") == \
        "I cannot choose a Netflix profile. Pick it on screen."
    assert call_tool("netflix_pilot", action="search") == "What should I look for on Netflix?"
    assert "Unknown action 'dance'" in call_tool("netflix_pilot", action="dance")
    assert fake_platform.called("open_url") == []
    fake_platform.answers["open_url"] = PlatformError("I could not open the browser.")
    assert call_tool("netflix_pilot", action="open") == "I could not open the browser."


def test_streaming_pilot_urls_and_honest_transport(call_tool, fake_platform):
    assert call_tool("streaming_pilot", provider="Crunchyroll", action="search",
                     query="one piece", surface="chrome", audio_pref="dub") == \
        "Opened the Crunchyroll search for one piece dub."
    assert call_tool("streaming_pilot", provider="netflix", action="open", surface="app") == \
        "Opened Netflix in the browser."
    assert fake_platform.called("open_url") == [
        ("https://www.crunchyroll.com/search?q=one+piece+dub", "chrome"),
        ("https://www.netflix.com",)]
    for action in ("pause", "resume", "stop", "next_episode", "skip_intro"):
        assert call_tool("streaming_pilot", provider="netflix", action=action) == \
            "I cannot control playback on Netflix. Use the player's own controls."
    assert "profile" in call_tool("streaming_pilot", provider="crunchyroll",
                                  action="select_profile")
    assert "No browser choice" in call_tool("streaming_pilot", provider="netflix",
                                            action="forget_browser")
    assert "Unknown provider" in call_tool("streaming_pilot", provider="hulu", action="open")
    assert len(fake_platform.called("open_url")) == 2
