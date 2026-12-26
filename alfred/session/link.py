"""The live link to Gemini. The only importer of the google.genai live API."""
from __future__ import annotations

import re
from typing import Any, AsyncIterator

from alfred.api import (AudioChunk, GenerationDone, GoAway, InputText, Interrupted, LinkClosed,
                        LinkSetup, OutputText, Resumable, ServerEvent, ToolCall, ToolCalls,
                        ToolCancel, TurnDone, Usage)

_CTRL = re.compile(r"<ctrl\d+>|[\x00-\x08\x0b-\x1f\x7f]")
_SENSITIVITY = {"high": "HIGH", "low": "LOW"}


def api_version(setup: LinkSetup) -> str:
    """Proactive audio only exists on v1alpha; everything else runs on the stable surface."""
    return "v1alpha" if setup.tier == 0 and setup.proactive_audio else "v1beta"


def build_config(setup: LinkSetup, types: Any) -> Any:
    """LiveConnectConfig for one connection. `types` is google.genai.types (or a stub)."""
    cfg: dict[str, Any] = {
        "response_modalities": ["AUDIO"],
        "input_audio_transcription": {},
        "output_audio_transcription": {},
        "system_instruction": setup.system_prompt,
        "session_resumption": types.SessionResumptionConfig(handle=setup.resume_handle),
        "context_window_compression": types.ContextWindowCompressionConfig(
            sliding_window=types.SlidingWindow()),
        "speech_config": types.SpeechConfig(voice_config=types.VoiceConfig(
            prebuilt_voice_config=types.PrebuiltVoiceConfig(voice_name=setup.voice))),
        # MINIMAL: the server default still thinks aloud on plain questions.
        "thinking_config": (types.ThinkingConfig(thinking_budget=-1) if setup.thinking
                            else types.ThinkingConfig(thinking_level="MINIMAL")),
    }
    if setup.tools:
        cfg["tools"] = [{"function_declarations": list(setup.tools)}]
    if api_version(setup) == "v1alpha":
        cfg["proactivity"] = types.ProactivityConfig(proactive_audio=True)
    if setup.tier < 2:
        turn = setup.turn_tuning or {}
        if turn.get("enabled"):
            detect: dict[str, Any] = {"silence_duration_ms": int(turn.get("silence_ms", 550)),
                                      "prefix_padding_ms": int(turn.get("prefix_ms", 150))}
            end = _SENSITIVITY.get(str(turn.get("end_sensitivity", "")).lower())
            start = _SENSITIVITY.get(str(turn.get("start_sensitivity", "")).lower())
            if end:
                detect["end_of_speech_sensitivity"] = f"END_SENSITIVITY_{end}"
            if start:
                detect["start_of_speech_sensitivity"] = f"START_SENSITIVITY_{start}"
            cfg["realtime_input_config"] = types.RealtimeInputConfig(
                automatic_activity_detection=types.AutomaticActivityDetection(**detect))
        res = str(setup.media_resolution or "default").lower()
        if res in ("low", "medium", "high"):
            cfg["media_resolution"] = f"MEDIA_RESOLUTION_{res.upper()}"
    return types.LiveConnectConfig(**cfg)


def _seconds(value: Any) -> float:
    """go_away.time_left arrives as '50s', a number or a timedelta depending on the SDK."""
    if hasattr(value, "total_seconds"):
        return float(value.total_seconds())
    try:
        return float(str(value or 0).strip().rstrip("s") or 0)
    except ValueError:
        return 0.0


def _text(transcription: Any) -> str:
    return _CTRL.sub("", str(getattr(transcription, "text", None) or ""))


def map_message(msg: Any) -> list[ServerEvent]:
    """One server message -> typed events, in the order the session must see them."""
    out: list[ServerEvent] = []
    upd = getattr(msg, "session_resumption_update", None)
    if upd is not None and getattr(upd, "resumable", False) and getattr(upd, "new_handle", None):
        out.append(Resumable(str(upd.new_handle)))
    sc = getattr(msg, "server_content", None)
    if sc is not None:
        for part in getattr(getattr(sc, "model_turn", None), "parts", None) or ():
            data = getattr(getattr(part, "inline_data", None), "data", None)
            if data and not getattr(part, "thought", False):
                out.append(AudioChunk(bytes(data)))
        heard, spoken = _text(getattr(sc, "input_transcription", None)), _text(
            getattr(sc, "output_transcription", None))
        if heard:
            out.append(InputText(heard))
        if spoken:
            out.append(OutputText(spoken))
        if getattr(sc, "interrupted", False):
            out.append(Interrupted())
    calls = getattr(getattr(msg, "tool_call", None), "function_calls", None) or ()
    if calls:
        out.append(ToolCalls(tuple(
            ToolCall(str(getattr(c, "id", "") or ""), str(c.name),
                     dict(getattr(c, "args", None) or {})) for c in calls)))
    ids = getattr(getattr(msg, "tool_call_cancellation", None), "ids", None) or ()
    if ids:
        out.append(ToolCancel(tuple(str(i) for i in ids)))
    if sc is not None and getattr(sc, "generation_complete", False):
        out.append(GenerationDone())
    if sc is not None and getattr(sc, "turn_complete", False):
        out.append(TurnDone())
    away = getattr(msg, "go_away", None)
    if away is not None:
        out.append(GoAway(_seconds(getattr(away, "time_left", None))))
    total = getattr(getattr(msg, "usage_metadata", None), "total_token_count", None)
    if total:
        out.append(Usage(int(total)))
    return out


def _closed(exc: BaseException) -> LinkClosed:
    """An SDK or websocket error as LinkClosed, keeping the close code and what the server said."""
    if isinstance(exc, LinkClosed):
        return exc
    rcvd = getattr(exc, "rcvd", None)
    code = getattr(rcvd, "code", None) or getattr(exc, "code", None)
    reason = str(getattr(rcvd, "reason", "") or exc or type(exc).__name__)
    return LinkClosed(reason, code if isinstance(code, int) else None)


class GeminiLink:
    """Implements alfred.api.Link over google.genai's AsyncSession."""

    def __init__(self, genai: Any = None) -> None:
        self._genai = genai          # injectable for tests; the real module is imported lazily
        self._types: Any = None
        self._cm: Any = None
        self._session: Any = None
        self.config: Any = None      # the LiveConnectConfig of the current connection

    async def connect(self, setup: LinkSetup) -> None:
        genai = self._genai
        if genai is None:
            import google.genai as genai  # heavy: only when a connection is really made
        self._types = genai.types
        self.config = build_config(setup, self._types)
        client = genai.Client(api_key=setup.api_key,
                              http_options={"api_version": api_version(setup)})
        cm = client.aio.live.connect(model=setup.model, config=self.config)
        try:
            self._session = await cm.__aenter__()
        except Exception as e:
            # Only what the server said becomes LinkClosed; DNS/TLS/timeouts keep their type
            # so the reconnect policy can tell a network fault from a rejection.
            if isinstance(getattr(e, "code", None), int) or getattr(e, "rcvd", None) is not None:
                raise _closed(e) from e
            raise
        self._cm = cm

    async def events(self) -> AsyncIterator[ServerEvent]:
        session = self._need()
        try:
            while True:
                seen = False
                # receive() ends at every turn_complete; the connection is over only when it
                # yields nothing at all.
                async for msg in session.receive():
                    seen = True
                    for ev in map_message(msg):
                        yield ev
                if not seen:
                    raise LinkClosed("connection closed", 1006)
        except LinkClosed:
            raise
        except Exception as e:
            raise _closed(e) from e

    async def send_audio(self, pcm: bytes) -> None:
        # audio=, never media=: Gemini 3.x closes with 1007 on the legacy media_chunks field.
        await self._call("send_realtime_input",
                         audio=self._types.Blob(data=pcm, mime_type="audio/pcm"))

    async def end_audio(self) -> None:
        await self._call("send_realtime_input", audio_stream_end=True)

    async def send_text(self, text: str) -> None:
        await self._call("send_client_content", turn_complete=True,
                         turns={"role": "user", "parts": [{"text": text}]})

    async def send_image(self, jpeg: bytes, note: str) -> None:
        t = self._types
        await self._call("send_client_content", turn_complete=True, turns=t.Content(
            role="user", parts=[t.Part(inline_data=t.Blob(data=jpeg, mime_type="image/jpeg")),
                                t.Part(text=note)]))

    async def send_tool_response(self, call: ToolCall, text: str,
                                 scheduling: str | None = None) -> None:
        fields: dict[str, Any] = {"id": call.id, "name": call.name, "response": {"result": text}}
        if scheduling:
            fields["scheduling"] = scheduling
        await self._call("send_tool_response",
                         function_responses=[self._types.FunctionResponse(**fields)])

    async def close(self) -> None:
        cm, self._cm, self._session = self._cm, None, None
        if cm is not None:
            try:
                await cm.__aexit__(None, None, None)
            except Exception:  # closing a dead socket is not news
                pass

    def _need(self) -> Any:
        if self._session is None:
            raise LinkClosed("not connected")
        return self._session

    async def _call(self, method: str, **kwargs: Any) -> None:
        session = self._need()
        try:
            await getattr(session, method)(**kwargs)
        except Exception as e:
            raise _closed(e) from e
