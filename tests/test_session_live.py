"""Session rules 1-10 (CONTRACTS 11) against FakeLink, fake audio and a virtual-time loop."""
from __future__ import annotations

import asyncio
import heapq
import logging
import re
import threading
from dataclasses import replace
from pathlib import Path
from typing import Any

import fake_link
import pytest
from conftest import FakeBus, FakeLLM

from alfred import bus as ev
from alfred import config as config_mod
from alfred.api import (AudioChunk, GoAway, InputText, Interrupted, LinkClosed, OutputText,
                        Resumable, Services, ToolCall, ToolCalls, ToolCancel, TurnDone)
from alfred.session import session as session_mod
from alfred.session.session import Session
from alfred.session.state import SendKind
from alfred.tools import Registry, ToolContext, ToolResult, ToolSpec
from alfred.tunables import Tunables

PCM = b"\x01\x00" * 512
ANNOUNCE = "[ANNOUNCE] Tell the user this now, in one short sentence: "


class SimLoop(asyncio.SelectorEventLoop):
    """Virtual time: with nothing ready and no pool work out, jump to the next timer."""
    def __init__(self) -> None:
        super().__init__()
        self.now, self.busy = 1000.0, 0

    def time(self) -> float:
        return self.now

    def run_in_executor(self, executor: Any, func: Any, *args: Any) -> Any:
        self.busy += 1
        fut = super().run_in_executor(executor, func, *args)
        fut.add_done_callback(lambda f: setattr(self, "busy", self.busy - 1))
        return fut

    def _run_once(self) -> None:
        while self._scheduled and self._scheduled[0]._cancelled:
            heapq.heappop(self._scheduled)._scheduled = False
            self._timer_cancelled_count -= 1
        if not self._ready and self._scheduled and not self.busy:
            self.now = max(self.now, self._scheduled[0]._when)
        super()._run_once()


class Mic:
    def __init__(self) -> None:
        self.opens = self.reopens = 0
        self.cb: Any = None

    def open(self, on_chunk: Any) -> None:
        self.opens += 1
        self.cb = on_chunk

    def close(self) -> None:
        self.cb = None

    def reopen(self) -> None:
        self.reopens += 1

    def is_open(self) -> bool:
        return self.cb is not None

    def feed(self, level: float, n: int = 1) -> None:
        for _ in range(n):
            if self.cb is not None:
                self.cb(PCM, level)


class Speaker:
    def __init__(self) -> None:
        self.opens = self.flushes = self.reopens = 0
        self.played: list[bytes] = []
        self.playing = False
        self.cbs: list[Any] = []

    def open(self) -> None:
        self.opens += 1

    def reopen(self) -> None:
        self.reopens += 1

    def play(self, pcm: bytes) -> None:
        self.played.append(pcm)
        self.playing = True

    def flush(self) -> None:
        self.flushes += 1
        if self.playing:
            self.drain()

    def drain(self) -> None:
        self.playing = False
        for fn in self.cbs:
            fn()

    def pending_s(self) -> float:
        return 0.0

    def on_drained(self, fn: Any) -> None:
        self.cbs.append(fn)


class Recorder:
    """Ducker, wake listener and memory in one: records the calls made on it."""
    def __init__(self) -> None:
        self.calls: list[str] = []
        self.on_wake: Any = None
        self.summaries: list[str] = []

    def duck(self) -> None:
        self.calls.append("duck")

    def restore(self) -> None:
        self.calls.append("restore")

    def start(self, on_wake: Any) -> None:
        self.calls.append("start")
        self.on_wake = on_wake

    def stop(self) -> None:
        self.calls.append("stop")

    def feed(self, pcm: bytes) -> None:
        self.calls.append("feed")

    def add_session_summary(self, summary: str, language: str = "") -> None:
        self.summaries.append(summary)


class Rig:
    def __init__(self, loop: SimLoop, *, key: str = "test-key", wake: bool = False,
                 tunables: Tunables | None = None, **settings: Any) -> None:
        self.loop = loop
        self.cfg = config_mod.get_config()
        self.cfg.update({"wake_word_enabled": wake, **settings,
                         **({"gemini_api_key": key} if key else {})})
        self.bus, self.link = FakeBus(), fake_link.FakeLink()
        self.mic, self.spk = Mic(), Speaker()
        self.ducker, self.wake, self.memory = Recorder(), Recorder(), Recorder()
        self.llm = FakeLLM()
        self.services = Services(audio_in=self.mic, audio_out=self.spk, wake=self.wake,
                                 ducker=self.ducker, llm=self.llm, memory=self.memory)
        self.registry = Registry()
        self.ran: list[str] = []
        self.t = tunables or Tunables.fast()
        self.session = Session(
            self.cfg, self.bus, self.services, self.t, self.registry,
            lambda: ToolContext(self.cfg, self.bus, self.services, None),
            lambda: self.link, lambda *a: "system prompt", loop.time)

    def tool(self, name: str, fn: Any = None, **kw: Any) -> None:
        def run(args: dict, ctx: ToolContext) -> Any:
            self.ran.append(name)
            return fn(args, ctx) if fn else f"{name} done"
        self.registry.add(ToolSpec(name, "d", {}, (), run, **kw))

    async def settle(self) -> None:
        for _ in range(3):
            for _ in range(25):
                await asyncio.sleep(0)
            while self.loop.busy:
                await asyncio.sleep(0)

    async def advance(self, seconds: float) -> None:
        await asyncio.sleep(seconds)
        await self.settle()

    async def push(self, *events: Any) -> None:
        self.link.push(*events)
        await self.settle()

    async def publish(self, event: Any) -> None:
        self.bus.publish(event)
        await self.settle()

    async def reply(self, *events: Any) -> None:
        """A whole spoken model turn: the events, turn complete, speaker dry, echo tail over."""
        await self.push(*(events or (AudioChunk(PCM),)), TurnDone())
        self.spk.drain()
        await self.advance(self.t.out_latency_s + self.t.echo_tail_s + self.t.user_quiet_s)

    def task_done(self) -> bool:
        return self.task.done()

    def states(self) -> list[str]:
        return [e.state for e in self.bus.of(ev.StateChanged)]

    def texts(self) -> list[str]:
        return [s[0] for s in self.link.of("text")]


def play(scenario: Any, *, caplog: Any = None, **kw: Any) -> None:
    async def main() -> None:
        rig = Rig(loop, **kw)
        task = rig.task = asyncio.ensure_future(rig.session.run())
        await rig.settle()
        try:
            await scenario(rig)
        finally:
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)
        assert rig.link.violations == []

    loop = SimLoop()
    try:
        loop.run_until_complete(main())
    finally:
        loop.close()
    if caplog is not None:
        assert [r.getMessage() for r in caplog.records if r.levelno >= logging.ERROR] == []


@pytest.fixture(autouse=True)
def _no_env_key(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("GEMINI_API_KEY", raising=False)


# ---- rule 1 and the self-interruption invariant ---------------------------------------
def test_nothing_from_the_app_is_sent_during_a_model_turn(caplog):
    async def scenario(r: Rig) -> None:
        await r.push(AudioChunk(PCM), OutputText("Working on it."))
        r.session.say("the timer is done")
        r.session.send_image(b"jpg", "[SCREEN MONITOR CHECK]")
        r.mic.feed(0.9, 5)
        await r.advance(r.t.keepalive_s / 2)
        assert r.link.sent == []                   # no text, no mic, no image, no keepalive
        for kind, payload in ((SendKind.APP_PROMPT, ("x",)), (SendKind.MIC_AUDIO, (PCM,)),
                              (SendKind.KEEPALIVE, ()), (SendKind.IMAGE, (b"j", "n"))):
            assert not await r.session._send(kind, *payload)   # the choke point itself refuses
        assert r.link.sent == []
        assert r.session.is_busy() and r.session.state() == "speaking"
    play(scenario, caplog=caplog)


def test_say_during_speech_is_delivered_after_drain_and_echo_tail(caplog):
    async def scenario(r: Rig) -> None:
        await r.push(AudioChunk(PCM))
        r.session.say("the timer is done")
        await r.push(TurnDone())
        assert r.texts() == []                     # server is done, the speaker is not
        r.spk.drain()
        await r.settle()
        assert r.texts() == []                     # inside the echo tail
        await r.advance(r.t.out_latency_s + r.t.echo_tail_s)
        assert r.texts() == [ANNOUNCE + "the timer is done"]
    play(scenario, caplog=caplog)


def test_one_prompt_at_a_time_and_keyed_prompts_replace(caplog):
    async def scenario(r: Rig) -> None:
        r.session.say("first")
        r.session.say("old", key="k")
        r.session.say("new", key="k")
        await r.settle()
        assert r.texts() == [ANNOUNCE + "first"]   # the next waits for this turn to complete
        await r.reply()
        assert r.texts() == [ANNOUNCE + "first", ANNOUNCE + "new"]
        await r.reply()
        r.session.say("ping", tag="SYSTEM_ALERT")
        await r.settle()
        assert r.texts()[-1] == "[SYSTEM_ALERT] ping"
    play(scenario, caplog=caplog)


def test_offline_and_expired_prompts_become_toasts(caplog):
    async def scenario(r: Rig) -> None:
        await r.push(AudioChunk(PCM))              # a model turn that never lets the prompt out
        r.session.say("too late", ttl_s=0.05)
        await r.advance(0.1)
        await r.reply()
        assert r.texts() == [] and r.bus.last(ev.Toast).text == "too late"
        await r.push(LinkClosed("connection reset", 1006))
        r.session.say("nobody home")
        await r.settle()
        assert r.bus.last(ev.Toast).text == "nobody home"
    play(scenario, caplog=caplog)


def test_only_send_touches_the_link():
    src = Path(session_mod.__file__).read_text(encoding="utf-8")
    body = src[src.index("    async def _send("):src.index("    def _keepalive(")]
    calls = re.findall(r"\.(send_audio|end_audio|send_text|send_image|send_tool_response)\(", src)
    assert calls and len(calls) == len(re.findall(
        r"\.(send_audio|end_audio|send_text|send_image|send_tool_response)\(", body))


# ---- user input ----------------------------------------------------------------------
def test_typed_text_interrupts_then_sends(caplog):
    async def scenario(r: Rig) -> None:
        await r.push(AudioChunk(PCM), OutputText("A very long answer"))
        r.link.allow_barge_in = True
        await r.publish(ev.UserText("stop, what time is it"))
        assert r.spk.flushes >= 1 and r.texts() == ["stop, what time is it"]
        assert r.session._ts.epoch == 1 and r.session.seconds_since_user() == 0.0
        finals = [(e.role, e.text) for e in r.bus.of(ev.Transcript) if e.final]
        assert finals == [("alfred", "A very long answer"), ("user", "stop, what time is it")]
        await r.push(AudioChunk(PCM))              # the answer to the typed text is played
        assert len(r.spk.played) == 2
    play(scenario, caplog=caplog)


def test_interrupted_flushes_the_speaker(caplog):
    async def scenario(r: Rig) -> None:
        await r.push(AudioChunk(PCM), Interrupted())
        assert r.spk.flushes == 1 and r.session.state() == "idle"
        await r.push(TurnDone(), AudioChunk(PCM))
        await r.publish(ev.Interrupt())            # Stop button: the rest of the reply is dropped
        assert r.spk.flushes == 2
        await r.push(AudioChunk(PCM), AudioChunk(PCM))
        assert len(r.spk.played) == 2
        await r.push(TurnDone(), AudioChunk(PCM))  # the next turn plays again
        assert len(r.spk.played) == 3
    play(scenario, caplog=caplog)


def test_mic_preroll_hangover_and_one_stream_end(caplog):
    async def scenario(r: Rig) -> None:
        r.mic.feed(0.0, 3)
        r.mic.feed(0.5)
        await r.settle()
        assert len(r.link.of("audio")) == 4 and r.session.state() == "listening"
        await r.advance(r.t.hangover_s)
        r.mic.feed(0.0, 3)
        await r.settle()
        assert len(r.link.of("audio")) == 4 and len(r.link.of("end_audio")) == 1
        await r.push(InputText("what time"), InputText(" is it"), AudioChunk(PCM))
        r.mic.feed(0.9, 3)                         # the model is speaking: the mic is shut
        await r.settle()
        assert len(r.link.of("audio")) == 4 and r.session._ts.epoch == 1
        lines = [(e.text, e.final) for e in r.bus.of(ev.Transcript) if e.role == "user"]
        assert lines == [("what time", False), ("what time is it", False),
                         ("what time is it", True)]
    play(scenario, caplog=caplog)


def test_mic_backlog_is_bounded_and_keeps_the_end_marker():
    async def scenario(r: Rig) -> None:
        s = r.session
        s._enqueue(session_mod._END)
        for _ in range(60):
            s._enqueue((PCM, False))
        assert len(s._micq) == r.t.mic_backlog and s._micq[0] is session_mod._END
    play(scenario)


def test_mute_closes_the_mic_and_sleep_starts_the_wake_listener(caplog):
    async def scenario(r: Rig) -> None:
        assert r.session.state() == "sleeping" and r.wake.calls == ["start"]
        r.mic.feed(0.9)
        await r.settle()
        assert r.wake.calls == ["start", "feed"] and r.link.sent == []
        r.wake.on_wake(0.9)
        await r.settle()
        assert r.session.is_awake() and r.wake.calls[-1] == "stop"
        await r.publish(ev.SetMuted(True))
        assert not r.mic.is_open() and r.bus.last(ev.MicMuted).muted
        assert r.session.state() == "muted"
        await r.publish(ev.SetMuted(False))
        assert r.mic.is_open()
        await r.publish(ev.ToggleAwake())
        assert r.session.state() == "sleeping" and r.wake.calls[-1] == "start"
    play(scenario, caplog=caplog, wake=True)


def test_file_attached_is_user_input(caplog, tmp_path):
    async def scenario(r: Rig) -> None:
        path = tmp_path / "notes.PDF"
        path.write_bytes(b"12345")
        await r.publish(ev.FileAttached(str(path)))
        assert r.texts() == [
            f"[FILE_UPLOADED] path={path} | name=notes.PDF | type=pdf | size=5 bytes | "
            "Briefly tell the user you have the file and ask what to do with it."]
        assert r.session._ts.epoch == 1
    play(scenario, caplog=caplog)


# ---- tools ---------------------------------------------------------------------------
def test_tool_replies_in_arrival_order_and_cancelled_call_is_never_answered(caplog):
    async def scenario(r: Rig) -> None:
        gate = threading.Event()
        r.tool("slow", lambda a, c: (gate.wait(5), "slow done")[1])
        r.tool("fast")
        r.tool("gone", lambda a, c: (gate.wait(5), "gone done")[1])
        r.link.push(ToolCalls((ToolCall("1", "slow", {}), ToolCall("2", "fast", {}),
                               ToolCall("3", "gone", {}))), ToolCancel(("3",)))
        for _ in range(50):
            await asyncio.sleep(0)
        assert r.link.of("tool") == [] and r.session.state() == "thinking"
        gate.set()
        await r.settle()
        assert r.link.of("tool") == [("1", "slow done", None), ("2", "fast done", None)]
        assert sorted(r.ran) == ["fast", "gone", "slow"]
    play(scenario, caplog=caplog)


def test_tool_image_follows_its_response_and_quiet_holds_prompts(caplog):
    async def scenario(r: Rig) -> None:
        r.tool("look", lambda a, c: ToolResult("[VISION_ACTIVE]", image=b"jpg", quiet_s=1.0,
                                               image_note="[IMAGE SOURCE: SCREEN CAPTURE]"),
               scheduling="WHEN_IDLE")
        await r.push(ToolCalls((ToolCall("1", "look", {}),)))
        assert r.link.sent == [("tool", "1", "[VISION_ACTIVE]", "WHEN_IDLE"),
                               ("image", b"jpg", "[IMAGE SOURCE: SCREEN CAPTURE]")]
        await r.reply()
        r.session.say("later")
        await r.advance(0.5)
        assert r.texts() == []                     # quiet_s holds the outbox
        await r.advance(0.6)
        assert r.texts() == [ANNOUNCE + "later"]
    play(scenario, caplog=caplog)


def test_then_sleep_runs_after_the_reply_was_spoken(caplog):
    async def scenario(r: Rig) -> None:
        r.tool("go_to_sleep", lambda a, c: ToolResult("Going to sleep.", then="sleep"))
        r.llm.replies.append("They said hello.")
        for _ in range(2):
            await r.push(InputText("hello"))
            await r.reply(OutputText("Hello."), AudioChunk(PCM))
        await r.push(ToolCalls((ToolCall("1", "go_to_sleep", {}),)))
        await r.push(AudioChunk(PCM))
        assert r.session.is_awake()
        await r.push(TurnDone())
        assert r.session.is_awake()                # still speaking the goodbye
        r.spk.drain()
        await r.settle()
        assert not r.session.is_awake() and r.states()[-1] == "sleeping"
        assert r.memory.summaries == ["They said hello."]      # summary on sleep
    play(scenario, caplog=caplog)


def test_tool_call_during_an_app_prompt_is_refused(caplog):
    async def scenario(r: Rig) -> None:
        r.tool("daily_brief")
        r.session.say("reminder")
        await r.settle()
        await r.push(ToolCalls((ToolCall("1", "daily_brief", {}),)))
        (call_id, text, scheduling), = r.link.of("tool")
        assert text.startswith("[ALREADY_DONE]") and scheduling == "SILENT" and r.ran == []
    play(scenario, caplog=caplog)


def test_tool_loop_triggers_exactly_one_fresh_reconnect(caplog):
    async def scenario(r: Rig) -> None:
        r.tool("daily_brief", once_per_request=True)
        await r.push(Resumable("h1"))
        for i in range(4):                         # one real run, then three suppressed repeats
            await r.push(ToolCalls((ToolCall(str(i), "daily_brief", {}),)))
        await r.advance(1.0)
        assert r.ran == ["daily_brief"] and len(r.link.of("tool")) == 4
        assert [s.resume_handle for s in r.link.setups] == [None, None]
        assert r.session.state() == "idle"
    play(scenario, caplog=caplog)


# ---- connection ----------------------------------------------------------------------
def test_reconnect_after_network_keeps_the_handle_and_devices_open_once(caplog):
    async def scenario(r: Rig) -> None:
        await r.push(Resumable("h1"))
        for _ in range(3):
            await r.push(LinkClosed("connection reset by peer", 1006))
            assert r.bus.last(ev.LinkStatus).status == "offline"
            assert r.bus.last(ev.LinkStatus).retry_in_s > 0
            await r.advance(r.t.backoff_cap_s)
        assert [s.resume_handle for s in r.link.setups] == [None, "h1", "h1", "h1"]
        assert r.mic.opens == 1 and r.spk.opens == 1
        assert r.bus.last(ev.LinkStatus).status == "online" and r.session.state() == "idle"
    play(scenario, caplog=caplog)


def test_resume_rejected_drops_the_handle(caplog):
    async def scenario(r: Rig) -> None:
        await r.push(Resumable("h1"))
        await r.push(LinkClosed("session handle not found", 1008))
        await r.advance(0.1)
        assert [s.resume_handle for s in r.link.setups] == [None, None]
    play(scenario, caplog=caplog)


def test_auth_failure_publishes_needs_setup_and_stops(caplog):
    async def scenario(r: Rig) -> None:
        await r.push(LinkClosed("API key not valid. Please pass a valid API key.", 1007))
        assert r.bus.last(ev.NeedsSetup).reason == "invalid_key"
        await r.advance(600.0)
        assert len(r.link.setups) == 1             # no hammering
        await r.publish(ev.ApiKeySaved())
        assert len(r.link.setups) == 2 and r.session.state() == "idle"
    play(scenario, caplog=caplog)


def test_no_connect_without_a_key(caplog):
    async def scenario(r: Rig) -> None:
        assert r.bus.last(ev.NeedsSetup).reason == "missing_key"
        await r.advance(600.0)
        assert r.link.setups == [] and r.session.state() == "offline"
        assert r.mic.opens == 1                    # devices do not wait for the key
        r.cfg.set("gemini_api_key", "fresh-key")
        await r.publish(ev.ApiKeySaved())
        assert [s.api_key for s in r.link.setups] == ["fresh-key"]
    play(scenario, caplog=caplog, key="")


def test_setup_carries_settings_and_config_rejection_lowers_the_tier(caplog):
    async def scenario(r: Rig) -> None:
        r.link.push(LinkClosed("Request contains an invalid argument.", 1007))
        await r.advance(5.0)
        first, second = r.link.setups
        assert (first.voice, first.thinking, first.tier, first.system_prompt) == (
            "Kore", True, 0, "system prompt")
        assert first.tools == r.registry.declarations() and second.tier == 1
    play(scenario, caplog=caplog, voice_name="Kore", thinking_enabled=True)


def test_go_away_reconnects_with_the_handle_after_the_turn(caplog):
    async def scenario(r: Rig) -> None:
        await r.push(Resumable("h1"), AudioChunk(PCM), GoAway(30.0))
        assert len(r.link.setups) == 1             # the reply is finished first
        await r.push(TurnDone())
        r.spk.drain()
        await r.settle()
        assert [s.resume_handle for s in r.link.setups] == [None, "h1"]
    play(scenario, caplog=caplog)


def test_settings_reconnect_once_and_device_change_never_reconnects(caplog):
    async def scenario(r: Rig) -> None:
        await r.push(Resumable("h1"))
        await r.publish(ev.ConfigChanged(frozenset({"input_device", "output_device"})))
        assert (r.mic.reopens, r.spk.reopens, len(r.link.setups)) == (1, 1, 1)
        await r.publish(ev.ConfigChanged(frozenset({"thinking_enabled", "user_name"})))
        assert [s.resume_handle for s in r.link.setups] == [None, "h1"]
        await r.push(Resumable("h2"))
        await r.publish(ev.ConfigChanged(frozenset({"voice_name"})))
        assert r.link.setups[-1].resume_handle is None   # the old voice lives in the handle
        r.session.clear_chat()
        await r.settle()
        assert len(r.link.setups) == 4 and r.bus.of(ev.ChatCleared)
    play(scenario, caplog=caplog)


# ---- idle, keepalive, sleep ----------------------------------------------------------
def test_ten_idle_minutes_send_only_keepalives(caplog):
    async def scenario(r: Rig) -> None:
        threads = threading.active_count()
        await r.advance(600.0)
        kinds = [s[0] for s in r.link.sent]
        assert kinds == ["audio", "end_audio"] * (len(kinds) // 2) and 28 <= len(kinds) // 2 <= 30
        assert set(r.link.of("audio")) == {(bytes(3200),)}
        assert len(r.link.setups) == 1 and threading.active_count() <= threads
    play(scenario, caplog=caplog, tunables=Tunables())


def test_keepalive_is_never_sent_in_a_model_turn(caplog):
    async def scenario(r: Rig) -> None:
        await r.push(AudioChunk(PCM))
        await r.advance(r.t.keepalive_s * 3)
        assert r.link.sent == []
        await r.reply()
        await r.advance(r.t.keepalive_s)
        assert r.link.of("audio") == [(bytes(3200),)]
    play(scenario, caplog=caplog, tunables=replace(Tunables.fast(), keepalive_s=0.01))


def test_asleep_ten_minutes_closes_the_link_and_wake_resumes(caplog):
    async def scenario(r: Rig) -> None:
        await r.push(Resumable("h1"))
        await r.publish(ev.ToggleAwake())          # awake
        await r.advance(r.t.wake_holdoff_s + r.t.auto_sleep_s)
        assert r.states()[-1] == "sleeping"        # quiet with the wake word on
        r.mic.feed(0.9, 3)
        await r.advance(300.0)
        assert r.link.connected and r.link.of("audio") and set(r.link.of("audio")) == {
            (bytes(3200),)}                        # asleep: keepalives only, never the mic
        await r.advance(400.0)
        assert not r.link.connected and len(r.link.setups) == 1
        await r.publish(ev.UserText("are you there"))
        assert [s.resume_handle for s in r.link.setups] == [None, "h1"]
        assert r.texts() == ["are you there"] and r.session.is_awake()
    play(scenario, caplog=caplog, wake=True)


# ---- publishing, ducking, shutdown ---------------------------------------------------
def test_states_link_status_and_ducking(caplog):
    async def scenario(r: Rig) -> None:
        assert r.states() == ["offline", "initialising", "idle"]
        assert [e.status for e in r.bus.of(ev.LinkStatus)] == ["connecting", "online"]
        await r.push(OutputText("Good"), AudioChunk(PCM), AudioChunk(PCM), OutputText(" morning."))
        assert r.states()[-2:] == ["thinking", "speaking"] and r.ducker.calls == ["duck"]
        await r.reply()
        assert r.states()[-1] == "idle" and r.ducker.calls == ["duck", "restore"]
        alfred = [(e.text, e.final) for e in r.bus.of(ev.Transcript) if e.role == "alfred"]
        assert alfred == [("Good", False), ("Good morning.", False), ("Good morning.", True)]
    play(scenario, caplog=caplog)


def test_shutdown_says_goodbye_saves_a_summary_and_ends(caplog):
    async def scenario(r: Rig) -> None:
        r.llm.replies.append("They talked about tea.")
        for _ in range(2):
            await r.push(InputText("tea please"))
            await r.reply(OutputText("Certainly."), AudioChunk(PCM))
        await r.publish(ev.ShuttingDown())
        assert r.texts() == [ANNOUNCE + "Goodbye. You are shutting down now."]
        assert not r.task_done()
        await r.reply(AudioChunk(PCM))
        assert r.task_done() and r.memory.summaries == ["They talked about tea."]
        assert not r.mic.is_open() and not r.bus.of(ev.QuitRequested)
    play(scenario, caplog=caplog)


def test_then_shutdown_skips_the_goodbye_and_asks_the_app_to_quit(caplog):
    async def scenario(r: Rig) -> None:
        r.tool("shutdown_alfred", lambda a, c: ToolResult("Goodbye.", then="shutdown"))
        await r.push(ToolCalls((ToolCall("1", "shutdown_alfred", {}),)))
        await r.reply(AudioChunk(PCM))
        assert r.task_done() and r.texts() == [] and len(r.bus.of(ev.QuitRequested)) == 1
    play(scenario, caplog=caplog)
