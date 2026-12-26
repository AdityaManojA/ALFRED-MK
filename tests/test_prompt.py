from __future__ import annotations

import datetime as dt
import json
import re

from conftest import GOLDEN

from alfred import config, prompt
from alfred.tools import Registry, ToolSpec

NOW = dt.datetime(2026, 12, 26, 9, 5)
TAGS = ("[ALREADY_DONE]", "[CONFIRMATION_PENDING]", "[ANNOUNCE]", "[PROACTIVE_CHECK]",
        "[VISION_ACTIVE]", "[TOOL_STARTING]", "[SYSTEM_ALERT]", "[STARTUP_BRIEFING]",
        "[Background Task Result]", "[SCREEN MONITOR CHECK]", "[FILE_UPLOADED]",
        "[IMAGE SOURCE: WEBCAM]", "[IMAGE SOURCE: SCREEN CAPTURE]")


def golden_names() -> list[str]:
    return sorted(json.loads(GOLDEN.read_text(encoding="utf-8")))


def full_registry() -> Registry:
    reg = Registry()
    for name in golden_names():
        reg.add(ToolSpec(name, "d", {}, (), lambda a, c: ""))
    return reg


class Mem:
    def __init__(self, block: str = "") -> None:
        self.block = block

    def prompt_block(self) -> str:
        return self.block


def build(memory=None, registry=None) -> str:
    return prompt.build_system_prompt(config.get_config(), memory,
                                      registry or full_registry(), NOW)


def section(text: str, name: str) -> str:
    return text.split(f"[{name}]\n", 1)[1].split("\n\n[", 1)[0]


def test_every_bracket_tag_is_explained():
    text = build()
    for tag in TAGS:
        assert tag in text, tag
    tagged = section(text, "TAGGED MESSAGES")
    done = tagged.split("[ALREADY_DONE]")[1].split("\n- [")[0]
    assert "not call" in done and "not announce" in done
    assert "silent" in tagged.split("[PROACTIVE_CHECK]")[1]
    pending = tagged.split("[CONFIRMATION_PENDING]")[1].split("\n- [")[0]
    assert "confirm" in pending and "Never say" in pending


def test_no_dead_names_no_alexa_no_restricted_path():
    text = build()
    low = text.lower()
    for dead in ("screen_capture", "shutdown_jarvis", "my_plugin", "alexa", "echo dot",
                 "jarvis", "heavenly", "personal-assistant", "d:\\"):
        assert dead not in low, dead


def test_every_snake_case_word_is_a_declared_tool():
    names = set(golden_names())
    text = build(registry=Registry())                     # static text only
    words = set(re.findall(r"\b[a-z][a-z0-9]*(?:_[a-z0-9]+)+\b", text))
    assert words and words <= names, words - names
    assert {"go_to_sleep", "shutdown_alfred"} <= words


def test_no_per_tool_routing():
    words = set(re.findall(r"\b[a-z][a-z0-9]*(?:_[a-z0-9]+)+\b", build(registry=Registry())))
    assert words == {"go_to_sleep", "shutdown_alfred"}
    assert "->" not in build()


def test_sleep_and_shutdown_phrase_rules():
    rules = section(build(), "SLEEP AND SHUTDOWN")
    for phrase in ("go to sleep", "take a nap", "stand down", "stop listening", "sleep mode"):
        assert phrase in rules.lower()
    assert "go_to_sleep" in rules and "shutdown_alfred" in rules
    assert "confirmation=true" in rules and "explicitly" in rules
    assert "song lyrics" in rules and "don't go to sleep" in rules


def test_time_identity_language_and_persona():
    text = build()
    assert "Saturday, December 26, 2026 — 09:05 AM" in text
    assert "Your name is Alfred." in text
    assert "follow the ADDRESS line in [IDENTITY]" in text
    assert "ADDRESS: Call the user 'sir' in English" in text
    assert "language of the user's most recent message" in text
    assert "not a sign of German" in text
    assert "then stop" in text
    assert "{" not in text and "# " not in text            # tokens filled, notes stripped


def test_config_names_and_wellbeing_switch():
    cfg = config.get_config()
    assert "Do not tell the user to rest" in build()
    cfg.update({"assistant_name": "Lucius", "user_name": "Bruce", "wellbeing_remarks": True})
    text = build()
    assert "Your name is Lucius." in text
    assert "ADDRESS: Always call the user 'Bruce'." in text
    assert "Do not tell the user to rest" not in text


def test_capabilities_are_the_registry_names_for_this_platform():
    reg = Registry()
    reg.add(ToolSpec("alpha_tool", "d", {}, (), lambda a, c: ""))
    reg.add(ToolSpec("other_os", "d", {}, (), lambda a, c: "", platforms=("no-such-os",)))
    text = build(registry=reg)
    assert "Your tools: alpha_tool\n" in text
    assert "Your tools: none" in prompt.build_system_prompt(config.get_config(), None, None, NOW)


def test_memory_block_is_placed_after_identity_and_not_re_rendered():
    block = "[WHAT YOU KNOW ABOUT THIS PERSON — x]\nName: {platform} {now}\n"
    text = build(memory=Mem(block))
    assert "Name: {platform} {now}" in text               # user data is never a token
    assert text.index("[IDENTITY]") < text.index("[WHAT YOU KNOW") < text.index("[VOICE]")
    assert "\n\n\n" not in text and "\n\n\n" not in build()


def test_failing_memory_does_not_stop_the_prompt():
    class Broken:
        def prompt_block(self) -> str:
            raise OSError("locked")
    assert "[VOICE]" in build(memory=Broken())


def test_under_1800_tokens_with_every_tool_named():
    text = build()
    assert len(text) / 4 < 1800, len(text) / 4            # ~4 characters per token
    assert len(text.split()) * 1.4 < 1800


def test_template_strips_notes_and_render_keeps_unknown_braces():
    template = prompt.load_template()
    assert not [l for l in template.splitlines() if l.startswith("#")]
    for token in ("{now}", "{assistant_name}", "{platform}", "{address}", "{memory}",
                  "{capabilities}", "{wellbeing}"):
        assert token in template
    assert prompt.render("a {x} {y}", {"x": "1"}) == "a 1 {y}\n"


def test_fallback_when_the_file_is_missing(monkeypatch):
    monkeypatch.setenv("ALFRED_STRICT", "0")
    from importlib import resources
    monkeypatch.setattr(resources, "files", lambda pkg: (_ for _ in ()).throw(OSError("gone")))
    text = build()
    assert text.startswith("You are Alfred, a voice assistant")


def test_window_context_tag_is_explained():
    assert "[WINDOW_CONTEXT]" in build()
