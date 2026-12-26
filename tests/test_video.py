from __future__ import annotations

import sys
import threading
import types

import pytest

from alfred import AlfredError
from alfred.bus import VideoCommand, VideoRequested, VideoState
from alfred.services import video as video_mod
from alfred.services.video import VideoService

INFO = {"title": "Keynote", "url": "https://cdn.example/k.mp4", "http_headers": {"Referer": "r"}}


def make(fake_bus, extract, clock=None):
    fake_bus.subscribe(VideoRequested, lambda e: None)      # stands in for the video view
    return VideoService(fake_bus, extract=extract, **({"clock": clock} if clock else {}))


def test_play_says_starting_and_publishes_the_stream(fake_bus):
    svc = make(fake_bus, lambda target: INFO)
    assert svc.play("apple keynote", start_s=30) == "Starting Keynote."
    assert fake_bus.last(VideoRequested) == VideoRequested(
        "https://cdn.example/k.mp4", "Keynote", 30.0, (("Referer", "r"),))


def test_a_newer_play_drops_the_older_resolve(fake_bus):
    entered, release, out = threading.Event(), threading.Event(), []

    def extract(target):
        if target == "old":
            entered.set()
            assert release.wait(2)
        return {"title": target.title(), "url": f"https://cdn.example/{target}"}

    svc = make(fake_bus, extract)
    worker = threading.Thread(target=lambda: out.append(svc.play("old")))
    worker.start()
    assert entered.wait(2)
    assert svc.play("new") == "Starting New."
    release.set()
    worker.join(2)
    assert out == ["A newer video request replaced Old."]
    assert [e.title for e in fake_bus.of(VideoRequested)] == ["New"]


def test_resolver_failure_is_a_sentence_and_nothing_is_published(fake_bus):
    def extract(target):
        raise RuntimeError("WARNING: x\nERROR: [youtube] abc123: Video unavailable")
    svc = make(fake_bus, extract)
    with pytest.raises(AlfredError, match=r"^I could not load that video: Video unavailable\.$"):
        svc.play("gone")
    with pytest.raises(AlfredError, match="found no video"):
        make(fake_bus, lambda t: {}).play("nothing")
    assert fake_bus.of(VideoRequested) == []


def test_split_streams_fall_back_to_a_muxed_format(fake_bus):
    formats = [{"url": "https://v", "vcodec": "vp9", "acodec": "none"},
               {"url": "https://both", "vcodec": "avc1", "acodec": "mp4a"}]
    svc = make(fake_bus, lambda t: {"title": "T", "formats": formats})
    svc.play("t")
    assert fake_bus.last(VideoRequested).url == "https://both"
    with pytest.raises(AlfredError, match="playable stream"):
        make(fake_bus, lambda t: {"title": "T", "formats": formats[:1]}).play("t")


def test_no_player_and_no_target(fake_bus):
    with pytest.raises(AlfredError, match="not available"):
        VideoService(fake_bus, extract=lambda t: INFO).play("x")
    with pytest.raises(AlfredError, match="What should I play"):
        make(fake_bus, lambda t: INFO).play("  ")


def test_local_file_plays_without_the_resolver(fake_bus, tmp_paths):
    clip = tmp_paths / "user" / "clip.mp4"
    clip.write_bytes(b"x")
    svc = make(fake_bus, lambda t: pytest.fail("resolver used for a local file"))
    assert svc.play(str(clip)) == "Starting clip."
    assert fake_bus.last(VideoRequested).url == clip.resolve().as_uri()


def test_default_extract_searches_with_the_legacy_format(monkeypatch):
    seen = {}

    class YoutubeDL:
        def __init__(self, opts):
            seen["opts"] = opts

        def __enter__(self):
            return self

        def __exit__(self, *a):
            return False

        def extract_info(self, query, download):
            seen["query"], seen["download"] = query, download
            return {"entries": [None, INFO]}

    monkeypatch.setitem(sys.modules, "yt_dlp", types.SimpleNamespace(YoutubeDL=YoutubeDL))
    assert video_mod._extract("lofi beats") == INFO
    assert seen["query"] == "ytsearch1:lofi beats" and seen["download"] is False
    assert seen["opts"]["format"] == video_mod.YTDLP_FORMAT and seen["opts"]["noplaylist"]
    video_mod._extract("https://example.com/v")
    assert seen["query"] == "https://example.com/v"


def test_commands_and_status(fake_bus, clock):
    svc = make(fake_bus, lambda t: INFO, clock)
    assert svc.command("pause") == "No video is loaded."
    assert fake_bus.of(VideoCommand) == []
    fake_bus.publish(VideoState("playing", "Keynote", 10.0, 100.0))
    clock.advance(5)
    assert svc.status()["position_s"] == 15.0
    assert svc.command("query_time") == "At 0:15 of 1:40, 1:25 left."
    assert svc.command("pause") == "Pausing the video."
    assert svc.command("toggle") == "Pausing the video."          # still reported as playing
    assert svc.command("seek", 155) == "Jumping to 2:35."
    assert svc.command("seek_rel", -30) == "Skipping back 0:30."
    assert svc.command("louder") == "Video volume 85 percent."
    assert svc.command("mute") == "Video muted."
    assert svc.command("unmute") == "Video volume 85 percent."
    assert svc.command("replay") == "Restarting the video."
    assert fake_bus.of(VideoCommand) == [
        VideoCommand("pause"), VideoCommand("pause"), VideoCommand("seek", 155.0),
        VideoCommand("seek_rel", -30.0), VideoCommand("volume", 85.0), VideoCommand("volume", 0.0),
        VideoCommand("volume", 85.0), VideoCommand("seek", 0.0), VideoCommand("resume")]
    fake_bus.publish(VideoState("paused", "Keynote", 20.0, 100.0))
    clock.advance(60)
    assert svc.status() == {"state": "paused", "title": "Keynote", "position_s": 20.0,
                            "duration_s": 100.0, "volume": 85}
    assert svc.command("toggle") == "Resuming the video."
    with pytest.raises(AlfredError):
        svc.command("dance")
    fake_bus.publish(VideoState("stopped"))                      # the view was closed
    assert svc.command("resume") == "No video is loaded."
