"""GeminiLink against a stub genai module: config per tier, wire calls, event mapping."""
from __future__ import annotations

import asyncio
import re
from pathlib import Path
from types import SimpleNamespace as NS
from typing import Any

import pytest

from alfred.api import (AudioChunk, GenerationDone, GoAway, InputText, Interrupted, LinkClosed,
                        LinkSetup, OutputText, Resumable, ToolCall, ToolCalls, ToolCancel,
                        TurnDone, Usage)
from alfred.session import link as link_mod
from alfred.session.link import GeminiLink, api_version, build_config, map_message

TUNING = {"enabled": True, "silence_ms": 550, "prefix_ms": 150, "end_sensitivity": "high",
          "start_sensitivity": "default"}
DECL = {"name": "calculate", "description": "d", "behavior": "NON_BLOCKING", "parameters": {
    "type": "OBJECT", "properties": {"q": {"type": "STRING", "description": ""}}, "required": []}}


class StubTypes:
    """Every google.genai.types class becomes a namespace recording its keyword arguments."""
    def __getattr__(self, name: str) -> Any:
        return lambda **kw: NS(kind=name, **kw)


class StubSession:
    def __init__(self, turns: list) -> None:
        self.calls: list[tuple[str, dict]] = []
        self.turns = turns

    async def send_realtime_input(self, **kw: Any) -> None:
        self.calls.append(("realtime", kw))

    async def send_client_content(self, **kw: Any) -> None:
        self.calls.append(("content", kw))

    async def send_tool_response(self, **kw: Any) -> None:
        self.calls.append(("tool", kw))

    async def receive(self) -> Any:
        turn = self.turns.pop(0) if self.turns else []
        for msg in turn:
            if isinstance(msg, BaseException):
                raise msg
            yield msg


class StubGenai:
    types = StubTypes()

    def __init__(self, *turns: list, fail: BaseException | None = None) -> None:
        self.session = StubSession(list(turns))
        self.fail = fail
        self.client_kw: dict = {}
        self.connect_kw: dict = {}
        self.exited = 0
        self.aio = NS(live=NS(connect=self._connect))

    def Client(self, **kw: Any) -> "StubGenai":
        self.client_kw = kw
        return self

    def _connect(self, **kw: Any) -> "StubGenai":
        self.connect_kw = kw
        return self

    async def __aenter__(self) -> StubSession:
        if self.fail is not None:
            raise self.fail
        return self.session

    async def __aexit__(self, *exc: Any) -> None:
        self.exited += 1


def setup(**kw: Any) -> LinkSetup:
    base: dict[str, Any] = dict(api_key="k", system_prompt="be brief", tools=[DECL],
                                turn_tuning=TUNING, resume_handle="h1")
    return LinkSetup(**{**base, **kw})


def run(coro: Any) -> Any:
    return asyncio.run(coro)


# ---- config ---------------------------------------------------------------------------
@pytest.mark.parametrize("tier, proactive, version, has_proactivity, has_tuning", [
    (0, True, "v1alpha", True, True),
    (0, False, "v1beta", False, True),
    (1, True, "v1beta", False, True),
    (2, True, "v1beta", False, False),
])
def test_config_per_tier(tier, proactive, version, has_proactivity, has_tuning):
    s = setup(tier=tier, proactive_audio=proactive)
    cfg = build_config(s, StubTypes())
    assert api_version(s) == version
    assert cfg.kind == "LiveConnectConfig" and cfg.response_modalities == ["AUDIO"]
    assert cfg.input_audio_transcription == {} and cfg.output_audio_transcription == {}
    assert cfg.system_instruction == "be brief"
    assert cfg.tools == [{"function_declarations": [DECL]}]
    assert cfg.session_resumption.handle == "h1"
    assert cfg.context_window_compression.sliding_window.kind == "SlidingWindow"
    assert cfg.speech_config.voice_config.prebuilt_voice_config.voice_name == "Charon"
    assert vars(cfg.thinking_config) == {"kind": "ThinkingConfig", "thinking_level": "MINIMAL"}
    assert hasattr(cfg, "proactivity") == has_proactivity
    assert not has_proactivity or cfg.proactivity.proactive_audio is True
    assert hasattr(cfg, "realtime_input_config") == has_tuning
    assert getattr(cfg, "media_resolution", None) == (
        "MEDIA_RESOLUTION_MEDIUM" if has_tuning else None)
    if has_tuning:
        detect = cfg.realtime_input_config.automatic_activity_detection
        assert vars(detect) == {
            "kind": "AutomaticActivityDetection", "silence_duration_ms": 550,
            "prefix_padding_ms": 150, "end_of_speech_sensitivity": "END_SENSITIVITY_HIGH"}


def test_config_optional_parts():
    cfg = build_config(setup(thinking=True, voice="Kore", media_resolution="default", tools=[],
                             turn_tuning={**TUNING, "enabled": False}, resume_handle=None),
                       StubTypes())
    assert vars(cfg.thinking_config) == {"kind": "ThinkingConfig", "thinking_budget": -1}
    assert cfg.speech_config.voice_config.prebuilt_voice_config.voice_name == "Kore"
    assert cfg.session_resumption.handle is None
    assert not hasattr(cfg, "realtime_input_config") and not hasattr(cfg, "media_resolution")
    assert not hasattr(cfg, "tools")


def test_config_is_accepted_by_the_real_sdk_types():
    types = pytest.importorskip("google.genai.types")     # builds objects only: no network
    for tier in (0, 1, 2):
        cfg = build_config(setup(tier=tier, turn_tuning={**TUNING, "start_sensitivity": "low"}),
                           types)
        assert cfg.thinking_config.thinking_level == types.ThinkingLevel.MINIMAL
        assert cfg.tools[0].function_declarations[0].name == "calculate"
    assert cfg.realtime_input_config is None
    assert types.FunctionResponse(id="1", name="x", response={"result": "t"},
                                  scheduling="WHEN_IDLE").scheduling.value == "WHEN_IDLE"


def test_only_this_module_imports_the_sdk_and_only_lazily():
    src = Path(link_mod.__file__).read_text(encoding="utf-8")
    assert re.findall(r"^(?:import|from) google.*$", src, re.M) == []
    assert "import google.genai as genai" in src


# ---- wire -----------------------------------------------------------------------------
def test_connect_and_sends():
    async def scenario() -> None:
        genai = StubGenai()
        link = GeminiLink(genai)
        await link.connect(setup(tier=0))
        assert genai.client_kw == {"api_key": "k", "http_options": {"api_version": "v1alpha"}}
        assert genai.connect_kw == {"model": "models/gemini-3.1-flash-live-preview",
                                    "config": link.config}
        await link.send_audio(b"pcm")
        await link.end_audio()
        await link.send_text("hello")
        await link.send_image(b"jpg", "[IMAGE SOURCE: WEBCAM]")
        call = ToolCall("7", "calculate", {})
        await link.send_tool_response(call, "4", "WHEN_IDLE")
        await link.send_tool_response(call, "4")
        (_, audio), (_, end), (_, text), (_, image), (_, tool), (_, plain) = genai.session.calls
        assert set(audio) == {"audio"}                         # audio=, never media=
        assert (audio["audio"].data, audio["audio"].mime_type) == (b"pcm", "audio/pcm")
        assert end == {"audio_stream_end": True}
        assert text == {"turn_complete": True,
                        "turns": {"role": "user", "parts": [{"text": "hello"}]}}
        blob, note = image["turns"].parts
        assert image["turn_complete"] is True and image["turns"].role == "user"
        assert (blob.inline_data.data, blob.inline_data.mime_type) == (b"jpg", "image/jpeg")
        assert note.text == "[IMAGE SOURCE: WEBCAM]"
        assert vars(tool["function_responses"][0]) == {
            "kind": "FunctionResponse", "id": "7", "name": "calculate",
            "response": {"result": "4"}, "scheduling": "WHEN_IDLE"}
        assert not hasattr(plain["function_responses"][0], "scheduling")
        await link.close()
        await link.close()
        assert genai.exited == 1
        with pytest.raises(LinkClosed):
            await link.send_text("late")
    run(scenario())


def test_connect_failures_keep_their_kind():
    async def scenario() -> None:
        rejected = Exception("API key not valid")
        rejected.code = 1007                                   # what the SDK's APIError carries
        with pytest.raises(LinkClosed) as e:
            await GeminiLink(StubGenai(fail=rejected)).connect(setup())
        assert (e.value.code, e.value.reason) == (1007, "API key not valid")
        with pytest.raises(OSError):                           # network faults keep their type
            await GeminiLink(StubGenai(fail=OSError("dns"))).connect(setup())
    run(scenario())


def test_events_span_turns_and_end_as_link_closed():
    async def scenario() -> None:
        gone = Exception("1011 Internal error")
        gone.code = 1011
        part = NS(inline_data=NS(data=b"\x01\x02"), thought=False)
        genai = StubGenai(
            [NS(server_content=NS(model_turn=NS(parts=[part]), turn_complete=False)),
             NS(server_content=NS(turn_complete=True))],
            [NS(server_content=NS(interrupted=True)), gone])
        link = GeminiLink(genai)
        await link.connect(setup())
        seen = []
        with pytest.raises(LinkClosed) as e:
            async for event in link.events():
                seen.append(event)
        assert seen == [AudioChunk(b"\x01\x02"), TurnDone(), Interrupted()]
        assert e.value.code == 1011

        quiet = GeminiLink(StubGenai())                        # a stream that just stops
        await quiet.connect(setup())
        with pytest.raises(LinkClosed):
            async for _ in quiet.events():
                pass
    run(scenario())


# ---- mapping --------------------------------------------------------------------------
def test_map_message_covers_every_server_event():
    call = NS(id="c1", name="calculate", args={"q": "2+2"})
    msg = NS(
        session_resumption_update=NS(resumable=True, new_handle="h2"),
        server_content=NS(
            model_turn=NS(parts=[NS(inline_data=NS(data=b"aa"), thought=False),
                                 NS(inline_data=NS(data=b"zz"), thought=True),
                                 NS(text="thinking", inline_data=None)]),
            input_transcription=NS(text="what is<ctrl46> two plus two"),
            output_transcription=NS(text="Four.\x00"),
            interrupted=True, generation_complete=True, turn_complete=True),
        tool_call=NS(function_calls=[call, NS(id=None, name="system_status", args=None)]),
        tool_call_cancellation=NS(ids=["c0"]),
        go_away=NS(time_left="42s"),
        usage_metadata=NS(total_token_count=1234))
    assert map_message(msg) == [
        Resumable("h2"), AudioChunk(b"aa"), InputText("what is two plus two"),
        OutputText("Four."), Interrupted(),
        ToolCalls((ToolCall("c1", "calculate", {"q": "2+2"}), ToolCall("", "system_status", {}))),
        ToolCancel(("c0",)), GenerationDone(), TurnDone(), GoAway(42.0), Usage(1234)]


def test_map_message_edges():
    assert map_message(NS()) == []
    not_resumable = NS(session_resumption_update=NS(resumable=False, new_handle="h"))
    assert map_message(not_resumable) == []                    # only when resumable
    assert map_message(NS(session_resumption_update=NS(resumable=True, new_handle=""))) == []
    assert map_message(NS(go_away=NS(time_left=None))) == [GoAway(0.0)]
    assert map_message(NS(go_away=NS(time_left=7))) == [GoAway(7.0)]
    assert map_message(NS(server_content=NS(output_transcription=NS(text=None)))) == []
