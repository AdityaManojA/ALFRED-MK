"""show_image and show_image_popup."""
from __future__ import annotations

from pathlib import Path

import pytest

from alfred import paths
from alfred.bus import CloseImage, ShowImage, Toast
from alfred.tools import images

PNG = b"\x89PNG\r\n\x1a\n" + b"0" * 32
JPEG = b"\xff\xd8\xff\xe0" + b"0" * 32
SEARCH = "api.openverse.org/v1/images"


@pytest.fixture(autouse=True)
def _fresh(monkeypatch):
    monkeypatch.setattr(images, "_deck", [])
    monkeypatch.setattr(images, "_at", [0])


def _results(*names: str) -> dict:
    return {"results": [{"url": f"https://pics.example/{n}", "creator": "Ann", "license": "by"}
                        for n in names]}


@pytest.mark.parametrize("name", ["show_image", "show_image_popup"])
def test_schema_parity(name, assert_matches_legacy):
    assert_matches_legacy(name)


def test_search_shows_the_first_image_silently(call_tool, fake_http, fake_bus):
    fake_http.on(SEARCH, json=_results("a.jpg", "b.jpg", "c.jpg"))
    fake_http.on("pics.example/a.jpg", content=JPEG)
    call_tool("show_image", query="red panda")
    assert call_tool.result.silent
    shown = fake_bus.last(ShowImage)
    assert (shown.index, shown.total, shown.caption) == (0, 3, "pics.example by Ann")
    cached = Path(shown.path)
    assert cached.parent == paths.cache_dir() / "images" and cached.read_bytes() == JPEG
    assert fake_bus.last(Toast).text == "Image 1 of 3: pics.example by Ann"
    method, url, kw = fake_http.calls[0]
    assert kw["params"] == {"q": "red panda", "page_size": 8} and kw["timeout"] == 6.0
    assert fake_http.calls[1][2]["timeout"] == 8.0


def test_next_prev_wrap_and_close(call_tool, fake_http, fake_bus):
    fake_http.on(SEARCH, json=_results("a.jpg", "b.png", "c.jpg"))
    fake_http.on("pics.example/a.jpg", content=JPEG)
    fake_http.on("pics.example/b.png", content=PNG)
    fake_http.on("pics.example/c.jpg", content=JPEG)
    call_tool("show_image", action="search", query="owl")
    call_tool("show_image", action="next")
    assert fake_bus.last(ShowImage).index == 1 and fake_bus.last(ShowImage).path.endswith(".png")
    call_tool("show_image", action="next")
    call_tool("show_image", action="cycle")
    assert fake_bus.last(ShowImage).index == 0            # wrapped round
    call_tool("show_image", action="previous")
    assert fake_bus.last(ShowImage).index == 2
    call_tool("show_image", action="prev")
    assert fake_bus.last(ShowImage).index == 1
    assert len(fake_http.calls) == 4                      # every image fetched once, then cached
    assert call_tool("show_image", action="close") == "Image closed."
    assert call_tool.result.silent and fake_bus.of(CloseImage)
    assert call_tool("show_image", action="next") == "There is no image search open."


def test_oversize_and_non_image_candidates_are_skipped(call_tool, fake_http, fake_bus,
                                                       monkeypatch):
    monkeypatch.setattr(images, "FETCH_MAX_BYTES", 100)
    fake_http.on(SEARCH, json=_results("big.jpg", "page.jpg", "gone.jpg", "ok.png"))
    fake_http.on("pics.example/big.jpg", content=JPEG + b"0" * 200)
    fake_http.on("pics.example/page.jpg", content=b"<html>not an image</html>")
    fake_http.on("pics.example/gone.jpg", status=404)
    fake_http.on("pics.example/ok.png", content=PNG)
    call_tool("show_image", query="owl")
    assert fake_bus.last(ShowImage).index == 3
    assert [p.suffix for p in (paths.cache_dir() / "images").iterdir()] == [".png"]


def test_nothing_loads_is_one_sentence(call_tool, fake_http, fake_bus):
    fake_http.on(SEARCH, json=_results("page.jpg"))
    fake_http.on("pics.example/page.jpg", content=b"<html></html>")
    assert call_tool("show_image", query="owl") == "I could not load an image of owl."
    assert not call_tool.result.silent and not fake_bus.of(ShowImage)
    assert call_tool("show_image", action="next") == "There is no image search open."


def test_search_failures(call_tool, fake_http, fake_bus):
    fake_http.on(SEARCH, json={"results": []})
    assert call_tool("show_image", query="zzz") == "I could not find an image of zzz."
    fake_http.on(SEARCH, error=ConnectionError())
    assert call_tool("show_image", query="owl") == "I could not reach api.openverse.org."
    assert call_tool("show_image") == "Tell me what picture to look for."
    assert not fake_bus.of(ShowImage)


def test_single_result_has_no_next(call_tool, fake_http):
    fake_http.on(SEARCH, json=_results("a.jpg"))
    fake_http.on("pics.example/a.jpg", content=JPEG)
    call_tool("show_image", query="owl")
    assert call_tool("show_image", action="next") == "That is the only image I found."


def test_cache_is_bounded(call_tool, fake_http, monkeypatch):
    monkeypatch.setattr(images, "CACHE_FILES", 2)
    fake_http.on(SEARCH, json=_results("a.jpg", "b.jpg", "c.jpg"))
    fake_http.on("pics.example/", content=JPEG)
    call_tool("show_image", query="owl")
    call_tool("show_image", action="next")
    call_tool("show_image", action="next")
    assert len(list((paths.cache_dir() / "images").iterdir())) == 2


def test_local_path_stays_local(call_tool, fake_http, fake_bus):
    desktop = Path.home() / "Desktop"
    desktop.mkdir()
    (desktop / "cat.png").write_bytes(PNG)
    call_tool("show_image", path="desktop/cat.png")
    shown = fake_bus.last(ShowImage)
    assert Path(shown.path) == (desktop / "cat.png").resolve() and shown.caption == "cat.png"
    assert call_tool.result.silent and fake_bus.last(Toast).text == "Image: cat.png"
    call_tool("show_image", query="~/Desktop/cat.png")
    assert len(fake_bus.of(ShowImage)) == 2 and fake_http.calls == []


def test_local_path_failures(call_tool, fake_bus, monkeypatch):
    desktop = Path.home() / "Desktop"
    desktop.mkdir()
    (desktop / "notes.png").write_bytes(b"just text")
    (desktop / "api_keys.json").write_bytes(PNG)
    (desktop / "huge.png").write_bytes(PNG)
    assert call_tool("show_image", path="desktop/nope.png") == "I could not find that image file."
    assert call_tool("show_image", path="desktop/notes.png") == (
        "That file is not an image I can show.")
    assert call_tool("show_image", path="desktop/api_keys.json") == (
        "I am not allowed to open that.")
    monkeypatch.setattr(images, "FETCH_MAX_BYTES", 10)
    assert call_tool("show_image", path="desktop/huge.png") == "That image is too large to show."
    assert not fake_bus.of(ShowImage)


def test_popup_uses_the_same_handler(call_tool, fake_bus):
    desktop = Path.home() / "Desktop"
    desktop.mkdir()
    (desktop / "map.jpg").write_bytes(JPEG)
    call_tool("show_image_popup", image_path="desktop/map.jpg")
    assert call_tool.result.silent and fake_bus.last(ShowImage).caption == "map.jpg"
    assert call_tool("show_image_popup", image_path="desktop/none.jpg") == (
        "I could not find that image file.")
    assert call_tool("show_image_popup") == "Missing: image_path."


# ---- review additions ------------------------------------------------------------
def test_next_with_the_query_repeated_still_cycles(call_tool, fake_http, fake_bus):
    fake_http.on(SEARCH, json=_results("a.jpg", "b.jpg"))
    fake_http.on("pics.example/", content=JPEG)
    call_tool("show_image", query="owl")
    call_tool("show_image", action="next", query="owl")
    assert fake_bus.last(ShowImage).index == 1
    assert [url for _, url, _ in fake_http.calls if SEARCH in url] == [fake_http.calls[0][1]]


def test_next_with_a_query_and_no_open_search_searches(call_tool, fake_http, fake_bus):
    fake_http.on(SEARCH, json=_results("a.jpg"))
    fake_http.on("pics.example/", content=JPEG)
    call_tool("show_image", action="next", query="owl")
    assert fake_bus.last(ShowImage).index == 0


def test_direct_image_url_is_fetched_not_searched(call_tool, fake_http, fake_bus):
    fake_http.on("pics.example/a.png", content=PNG)
    call_tool("show_image", query="https://pics.example/a.png")
    shown = fake_bus.last(ShowImage)
    assert shown.caption == "pics.example" and shown.total == 1 and call_tool.result.silent
    assert len(fake_http.calls) == 1
    fake_http.on("pics.example/page", content=b"<html>")
    assert call_tool("show_image", query="https://pics.example/page") == (
        "I could not load an image of that.")


def test_loading_stops_at_the_time_budget(call_tool, fake_http, fake_bus, monkeypatch, clock):
    real = images.net.get_bytes

    def slow(url, **kw):
        clock.advance(15)
        return real(url, **kw)
    monkeypatch.setattr(images, "_clock", clock)
    monkeypatch.setattr(images.net, "get_bytes", slow)
    fake_http.on(SEARCH, json=_results("a", "b", "c", "d"))
    fake_http.on("pics.example/", content=b"<html>")
    assert call_tool("show_image", query="owl") == "I could not load an image of owl."
    assert len(fake_http.calls) == 3          # the search and two tries, not all four


def test_cancelled_call_fetches_nothing(call_tool, ctx, fake_http, fake_bus):
    fake_http.on(SEARCH, json=_results("a.jpg"))
    ctx.cancel.set()
    assert call_tool("show_image", query="owl") == "I could not load an image of owl."
    assert len(fake_http.calls) == 1


def test_long_creator_is_trimmed(call_tool, fake_http, fake_bus):
    fake_http.on(SEARCH, json={"results": [{"url": "https://pics.example/a.jpg",
                                             "creator": "A\n" + "x" * 500}]})
    fake_http.on("pics.example/", content=JPEG)
    call_tool("show_image", query="owl")
    caption = fake_bus.last(ShowImage).caption
    assert "\n" not in caption and len(caption) < 90


def test_cache_write_failure_is_one_sentence(call_tool, fake_http, fake_bus, monkeypatch):
    def full(*a, **k):
        raise OSError(28, "No space left on device")
    monkeypatch.setattr(images.os, "replace", full)
    fake_http.on(SEARCH, json=_results("a.jpg"))
    fake_http.on("pics.example/", content=JPEG)
    assert call_tool("show_image", query="owl") == "I could not load an image of owl."


def test_unreadable_local_file_is_one_sentence(call_tool, fake_bus):
    import os
    desktop = Path.home() / "Desktop"
    desktop.mkdir()
    locked = desktop / "locked.png"
    locked.write_bytes(PNG)
    locked.chmod(0)
    if os.access(locked, os.R_OK):
        pytest.skip("permissions are not enforced here")
    assert call_tool("show_image", path="desktop/locked.png") == (
        "I could not open that image file.")


def test_windows_drive_path_is_local_not_a_web_search(call_tool, fake_http):
    assert call_tool("show_image", query="C:\\Users\\me\\cat") == (
        "I could not find that image file.")
    assert fake_http.calls == []
