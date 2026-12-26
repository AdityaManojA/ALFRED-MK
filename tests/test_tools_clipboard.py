from __future__ import annotations

import json
import sys

import pytest

import alfred.tools.clipboard as clipboard
from alfred import paths, store


class FakePyperclip:
    def __init__(self) -> None:
        self.value, self.broken = "", False

    def paste(self) -> str:
        if self.broken:
            raise RuntimeError("no clipboard")
        return self.value

    def copy(self, text: str) -> None:
        if self.broken:
            raise RuntimeError("no clipboard")
        self.value = text


@pytest.fixture
def clip(monkeypatch) -> FakePyperclip:
    fake = FakePyperclip()
    monkeypatch.setitem(sys.modules, "pyperclip", fake)
    return fake


def stored() -> list[dict]:
    return json.loads(paths.clipboard_file().read_text(encoding="utf-8"))


def test_schemas_match_legacy(assert_matches_legacy):
    assert_matches_legacy("clipboard_manager")
    assert_matches_legacy("clipboard_history")


def test_copy_recent_and_paste_share_one_numbering(call_tool, clip, fake_platform):
    for text in ("alpha", "beta", "gamma"):
        assert call_tool("clipboard_manager", action="copy", text=text) == "Copied."
    assert call_tool("clipboard_manager", action="recent") == "1. gamma\n2. beta\n3. alpha"
    assert call_tool("clipboard_manager", action="recent", count=1) == "1. gamma"
    assert call_tool("clipboard_history", action="show") == "1. gamma\n2. beta\n3. alpha"
    assert call_tool("clipboard_manager", action="search", query="BET") == "2. beta"
    assert call_tool("clipboard_manager", action="paste", index="2") == \
        "Item 2 is on the clipboard."
    assert clip.value == "beta" and fake_platform.called("paste_text") == []
    assert call_tool("clipboard_manager", action="paste", index=3, auto_paste=True) == \
        "Pasted item 3."
    assert fake_platform.called("paste_text") == [("alpha",)]
    item = stored()[0]
    assert call_tool("clipboard_manager", action="paste", index=item["id"]) == \
        "Item 1 is on the clipboard."
    assert clip.value == "gamma"
    assert call_tool("clipboard_manager", action="paste", index="9").startswith(
        "There is no clipboard item 9.")
    assert set(item) == {"id", "text", "preview", "type", "timestamp", "char_count",
                         "word_count", "source_app"}
    assert item["source_app"] == "Finder" and item["type"] == "text"


def test_listing_takes_in_the_current_clipboard(call_tool, clip):
    clip.value = "https://example.com/a?b=Xy12&c=9"     # the legacy entropy rule dropped URLs
    assert call_tool("clipboard_history", action="latest") == \
        "The newest clipboard item is: https://example.com/a?b=Xy12&c=9"
    assert stored()[0]["type"] == "url"
    call_tool("clipboard_manager", action="recent")
    assert len(stored()) == 1                           # same text is not stored twice


@pytest.mark.parametrize("secret", [
    "ghp_" + "a1B2" * 9, "sk-" + "x" * 32, "token AIzaSy" + "k" * 33, "xoxb-1234567890-abc",
    "-----BEGIN RSA PRIVATE KEY-----\nabc", "-----BEGIN PRIVATE KEY-----", "   "])
def test_secrets_are_never_stored(call_tool, clip, secret):
    clip.value = secret
    assert call_tool("clipboard_history", action="show") == "The clipboard history is empty."
    assert "did not keep" in call_tool("clipboard_history", action="push", text=secret) \
        or not secret.strip()
    if secret.strip():
        assert "did not keep" in call_tool("clipboard_manager", action="copy", text=secret)
        assert clip.value == secret                     # still copied, only not remembered
    assert not paths.clipboard_file().exists()


def test_password_manager_and_configured_secrets_are_skipped(call_tool, ctx, clip,
                                                             fake_platform):
    ctx.config.set("gmail_app_password", "hunter2hunter2")
    assert "did not keep" in call_tool("clipboard_history", action="push",
                                       text="login hunter2hunter2 ok")
    fake_platform.answers["frontmost"] = ("1Password 7", "Vault")
    assert "did not keep" in call_tool("clipboard_history", action="push", text="plain words")
    assert not paths.clipboard_file().exists()


def test_legacy_file_with_embeddings_loads_and_is_cleaned(call_tool, clip):
    legacy = [{"id": "clip_20260101_100000_abcdef", "text": "old one", "preview": "old one",
               "type": "text", "timestamp": "2026-01-01T10:00:00", "char_count": 7,
               "word_count": 2, "source_app": "desktop", "embedding": [0.1] * 384},
              "junk", {"id": "x", "text": "older", "embedding": None}]
    paths.clipboard_file().parent.mkdir(parents=True)
    paths.clipboard_file().write_text(json.dumps(legacy), encoding="utf-8")
    assert call_tool("clipboard_manager", action="recent") == "1. old one\n2. older"
    assert call_tool("clipboard_manager", action="paste", index="1") == \
        "Item 1 is on the clipboard."
    call_tool("clipboard_history", action="push", text="new")
    assert [i["text"] for i in stored()] == ["new", "old one", "older"]
    assert all("embedding" not in i for i in stored())


def test_cap_is_fifty_newest_first(call_tool, clip):
    for n in range(55):
        call_tool("clipboard_history", action="push", text=f"item {n}")
    call_tool("clipboard_history", action="push", text="item 30")       # moves, no duplicate
    texts = [i["text"] for i in stored()]
    assert len(texts) == clipboard.MAX_ITEMS == 50
    assert texts[:2] == ["item 30", "item 54"] and texts[-1] == "item 5"
    assert texts.count("item 30") == 1


def test_search_misses_and_prompts(call_tool, clip):
    call_tool("clipboard_history", action="push", text="hello world")
    assert call_tool("clipboard_manager", action="search", query="zzz") == \
        "Nothing in the clipboard history matches zzz."
    assert call_tool("clipboard_manager", action="search") == "What should I look for?"
    assert call_tool("clipboard_manager", action="copy") == "What should I copy?"
    assert call_tool("clipboard_manager", action="explode").startswith("Unknown action.")
    assert call_tool("clipboard_history", action="explode").startswith("Unknown action.")


def test_clear_and_undo(call_tool, clip):
    call_tool("clipboard_history", action="push", text="keep me")
    assert call_tool("clipboard_history", action="clear") == \
        "The clipboard history is empty now."
    assert stored() == []
    assert call_tool("clipboard_history", action="show") == "The clipboard history is empty."
    store.undo()
    assert [i["text"] for i in stored()] == ["keep me"]


def test_clipboard_unreachable_is_a_sentence(call_tool, clip):
    clip.broken = True
    assert call_tool("clipboard_manager", action="copy", text="x") == \
        "I could not reach the clipboard."
    call_tool("clipboard_history", action="push", text="x")
    assert call_tool("clipboard_manager", action="paste", index="1") == \
        "I could not reach the clipboard."
    assert call_tool("clipboard_manager", action="recent") == "1. x"   # history still readable
