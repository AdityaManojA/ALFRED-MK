"""The session task: one coroutine that connects, pumps the mic, receives and sends.

Everything that reaches the live link goes through `Session._send`, which asks
`TurnState.may_send` first. All state is touched on the loop thread only; other
threads come in through `_post`.
"""
from __future__ import annotations

import asyncio
import os
import time
from collections import deque
from concurrent.futures import ThreadPoolExecutor
from typing import Any, Callable, Coroutine

from alfred import bus as ev
from alfred import log as _log
from alfred.api import (AudioChunk, GoAway, InputText, Interrupted, LinkClosed, LinkSetup,
                        OutputText, Resumable, ToolCall, ToolCalls, ToolCancel, TurnDone, Usage)
from alfred.session.dispatch import Dispatcher
from alfred.session.outbox import AppPrompt, Outbox
from alfred.session.reconnect import ReconnectPolicy, classify
from alfred.session.state import SendKind, TurnState, Verdict

log = _log.get(__name__)

_END = object()                   # end-of-speech marker in the mic queue
_KEEPALIVE = bytes(3200)          # 0.1 s of silence; the server drops sessions idle for ~2 min
_ASLEEP_CLOSE_S = 600.0           # rule 10: asleep this long, the link is closed until wake
_CONNECT_TIMEOUT_S = 20.0
_RECONNECT_KEYS = frozenset({"voice_name", "thinking_enabled", "proactive_audio",
                             "media_resolution", "turn_tuning", "assistant_name", "user_name"})
_GOODBYE = AppPrompt("Goodbye. You are shutting down now.")
_SUMMARY = ("Summarise this conversation between a user and their voice assistant in two short "
            "sentences, as plain facts worth remembering next time. No greeting.\n\n")


class Session:
    """Implements alfred.api.SessionAPI. Construct anywhere, then `await run()` on the loop."""

    def __init__(self, config: Any, bus: Any, services: Any, tunables: Any, registry: Any,
                 make_ctx: Callable[[], Any], link_factory: Callable[[], Any],
                 prompt_builder: Callable[..., str],
                 clock: Callable[[], float] = time.monotonic) -> None:
        self._config, self._bus, self._services, self._t = config, bus, services, tunables
        self._registry, self._link_factory = registry, link_factory
        self._prompt_builder = prompt_builder
        self._clock = clock
        self._ts = TurnState(tunables, wake_enabled=config.flag("wake_word_enabled"))
        self._gate = self._ts.gate()            # read by the audio thread; swapped, never mutated
        self._outbox = Outbox()
        self._policy = ReconnectPolicy(tunables)
        self._disp = Dispatcher(
            registry, make_ctx, tunables, clock=clock, on_late_result=lambda name, text: self.say(
                f"{name}: {text}", tag="Background Task Result", key=f"late:{name}"))
        self._pool = ThreadPoolExecutor(tunables.tool_pool, thread_name_prefix="tool")
        self._loop: asyncio.AbstractEventLoop | None = None
        self._early: list[tuple] = []           # posts made before run() started
        self._tasks: set[asyncio.Future] = set()
        # connection
        self._link: Any = None
        self._online = self._connecting = self._parked = self._quit = False
        self._fresh = self._key_saved = self._go_away = False
        self._handle: str | None = None         # resume handle: memory only, never on disk
        self._end: tuple[BaseException | None, bool] | None = None
        self._stash: list[str] = []             # user text typed while the link was coming up
        self._timer: asyncio.TimerHandle | None = None      # the one TurnState deadline
        self._armed_for: float | None = None
        self._last_send = self._slept_at = 0.0
        # mic: the audio thread owns _preroll and _open_until, the loop owns _micq
        self._micq: deque = deque()
        self._preroll: deque[bytes] = deque(maxlen=tunables.preroll_chunks)
        self._open_until = 0.0
        self._ptt, self._ptt_held = config.flag("push_to_talk_enabled"), False
        self._mic_open = self._wake_on = self._ducked = False
        # turn
        self._ui = self._heard = self._said = self._last_frag = self._then = ""
        self._calls: dict[str, ToolCall] = {}
        self._cancelled: set[str] = set()
        self._server_turn = self._discard = self._then_armed = self._delivering = False
        self._image: tuple[bytes, str] | None = None
        self._lines: list[str] = []             # this conversation, for the summary
        self._shutdown_started = self._from_bus = False

    # ---- SessionAPI (thread-safe) -------------------------------------------------------
    def say(self, text: str, *, tag: str = "ANNOUNCE", key: str = "", priority: int = 5,
            ttl_s: float = 120.0, tools_allowed: bool = False,
            needs_awake: bool = False) -> None:
        self._post(self._say, AppPrompt(str(text), tag, key, priority, ttl_s, tools_allowed,
                                        needs_awake))

    def send_user_text(self, text: str, *, source: str = "ui") -> None:
        self._post(self._user_text, str(text), str(text))

    def send_image(self, jpeg: bytes, note: str) -> None:
        self._post(self._queue_image, jpeg, note)

    def interrupt(self) -> None:
        self._post(self._interrupt)

    def sleep(self, reason: str = "") -> None:
        self._post(self._sleep, reason)

    def wake(self, reason: str = "") -> None:
        self._post(self._wake, reason)

    def reconnect(self, reason: str, *, fresh: bool = False) -> None:
        self._post(self._reconnect, reason, fresh)

    def request_shutdown(self) -> None:
        self._post(self._begin_shutdown, True)

    def clear_chat(self) -> None:
        self._post(self._clear_chat)

    def state(self) -> str:
        return self._ts.ui_state()

    def is_awake(self) -> bool:
        return self._ts.awake()

    def is_busy(self) -> bool:
        return bool(self._calls) or self._ts.ui_state() in ("listening", "thinking", "speaking")

    def seconds_since_user(self) -> float:
        return self._ts.seconds_since_user(self._clock())

    def hold_prompts(self, seconds: float) -> None:
        self._post(self._hold, float(seconds))

    # ---- the one coroutine --------------------------------------------------------------
    async def run(self) -> None:
        loop = self._loop = asyncio.get_running_loop()
        self._nudge, self._mic_evt = asyncio.Event(), asyncio.Event()
        self._model_evt, self._idle_evt = asyncio.Event(), asyncio.Event()
        post = loop.call_soon_threadsafe
        handlers = {
            ev.UserText: lambda e: self._user_text(e.text, e.text),
            ev.FileAttached: lambda e: self._file(e.path),
            ev.Interrupt: lambda e: self._interrupt(),
            ev.SetMuted: lambda e: self._set_muted(e.muted),
            ev.ToggleAwake: lambda e: self._toggle_awake(),
            ev.PttHeld: lambda e: self._ptt_change(e.down),
            ev.ApiKeySaved: lambda e: self._retry(True),
            ev.RetryRequested: lambda e: self._retry(False),
            ev.ConfigChanged: lambda e: self._config_changed(e.keys),
            ev.ShuttingDown: lambda e: self._begin_shutdown(False),
            ev.QuitRequested: lambda e: setattr(self, "_from_bus", True),
        }
        unsubscribe = [self._bus.subscribe(t, h, post=post) for t, h in handlers.items()]
        out = self._services.audio_out
        if out is not None:                     # devices open once and outlive every connection
            out.open()
            out.on_drained(lambda: self._post(self._drained))
        pump = asyncio.ensure_future(self._mic_pump())
        early, self._early = self._early, []
        for fn, args in early:
            fn(*args)
        self._changed()
        try:
            while not self._quit:
                await self._cycle()
        finally:
            for unsub in unsubscribe:
                unsub()
            for task in (pump, *self._tasks):
                task.cancel()
            if self._timer is not None:
                self._timer.cancel()
            self._devices(False)
            if self._ducked and self._services.ducker is not None:
                self._ducked = False
                self._services.ducker.restore()
            self._pool.shutdown(wait=False, cancel_futures=True)
        if not self._from_bus:                  # nobody else is driving the exit: ask the app
            self._bus.publish(ev.QuitRequested())

    async def _cycle(self) -> None:
        """One connection: wait until allowed, connect, receive until closed, decide."""
        t, loop = self._t, self._loop
        key = self._config.api_key()
        if not key:
            self._bus.publish(ev.NeedsSetup("missing_key"))
            self._status("offline", "An API key is needed.")
        if not key or self._parked:             # no connect attempt without a key
            await self._pause(None)
            return
        now = self._clock()
        self._policy.on_connect_attempt(now)
        self._ts.on_connecting(now)
        self._connecting = True
        self._status("connecting")
        self._changed()
        link, exc, voluntary = self._link_factory(), None, False
        try:
            setup = await loop.run_in_executor(self._pool, self._setup, key)
            await asyncio.wait_for(link.connect(setup), _CONNECT_TIMEOUT_S)
        except Exception as e:
            exc = e
            await link.close()
        else:
            if self._quit:
                await link.close()
            else:
                exc, voluntary = await self._live(link)
        finally:
            self._connecting = False
        if self._quit:
            return
        kind = classify(exc, voluntary=voluntary)
        d = self._policy.on_closed(kind, self._clock())
        log.info("link closed: %s (%s) retry in %.1f s", kind.name, exc or "clean", d.delay_s)
        if d.drop_handle or self._fresh:
            self._handle = None
        self._fresh = False
        if d.needs_setup:                       # AUTH stops instead of retrying
            self._key_saved = False
            self._bus.publish(ev.NeedsSetup("invalid_key"))
            self._status("offline", "The API key was rejected.")
            while not self._key_saved and not self._quit:
                await self._pause(None)
            return
        self._status("offline", "Asleep." if self._parked else "Too many reconnects."
                     if d.offline_hold else "Reconnecting.", d.delay_s)
        if d.delay_s > 0 and not self._parked:
            await self._pause(d.delay_s)

    async def _live(self, link: Any) -> tuple[BaseException | None, bool]:
        """Online until the link ends. Returns (cause, voluntary)."""
        now = self._clock()
        self._link, self._online, self._end = link, True, None
        self._replies: asyncio.Queue = asyncio.Queue()
        self._policy.on_connected(now)
        self._ts.on_connected(now)
        self._status("online")
        self._last_send = now
        self._ka = self._loop.call_later(self._t.keepalive_s, self._keepalive)
        self._changed()
        replier = asyncio.ensure_future(self._reply_loop(self._replies))
        stash, self._stash = self._stash, []
        for text in stash:
            await self._send(SendKind.USER_TEXT, text)
        exc: BaseException | None = None
        try:
            async for event in link.events():   # ends when the link closes, ours or theirs
                self._on_event(event)
        except Exception as e:
            exc = e
            if not isinstance(e, LinkClosed):   # a bug of ours, not the network: say so
                log.exception("receive loop failed")
        finally:
            replier.cancel()
            self._link, self._online = None, False
            self._ka.cancel()
            self._calls.clear()
            self._cancelled.clear()
            self._server_turn = self._discard = self._go_away = False
            self._then_armed = bool(self._then)
            self._finish_lines()
            self._ts.on_disconnected(self._clock())
            await link.close()
            self._changed()
        return self._end if self._end is not None else (exc, False)

    def _setup(self, key: str) -> LinkSetup:
        """Pool thread: the prompt builder reads files."""
        cfg = self._config
        return LinkSetup(
            api_key=key, tools=self._registry.declarations(),
            system_prompt=self._prompt_builder(cfg, self._services.memory, self._registry),
            voice=cfg.voice_name, resume_handle=self._handle,
            thinking=cfg.flag("thinking_enabled"), tier=self._policy.tier,
            proactive_audio=cfg.flag("proactive_audio"),
            media_resolution=str(cfg.get("media_resolution", "medium")),
            turn_tuning=cfg.turn_tuning())

    def _end_link(self, exc: BaseException | None = None, *, voluntary: bool = True) -> None:
        link = self._link
        if link is None or self._end is not None:
            return
        self._end = (exc, voluntary)
        self._spawn(link.close())               # events() ends, and with it _live()

    # ---- the choke point ----------------------------------------------------------------
    async def _send(self, kind: SendKind, *payload: Any) -> bool:
        """The only caller of the link's send methods. False when refused or the link died."""
        link = self._link
        if link is None or not self._ts.may_send(kind, self._clock()):
            return False
        try:
            if kind is SendKind.MIC_AUDIO:
                await (link.end_audio() if payload[0] is _END else link.send_audio(payload[0]))
            elif kind in (SendKind.USER_TEXT, SendKind.APP_PROMPT):
                await link.send_text(payload[0])
            elif kind is SendKind.TOOL_RESPONSE:
                await link.send_tool_response(*payload)
            elif kind is SendKind.IMAGE:
                await link.send_image(*payload)
            else:
                await link.send_audio(_KEEPALIVE)
                await link.end_audio()
        except LinkClosed as e:
            if self._link is link:
                self._end_link(e, voluntary=False)
            return False
        self._last_send = self._clock()
        return True

    def _keepalive(self) -> None:
        """The only repeating timer: re-armed from the time of the last send."""
        now = self._clock()
        if not self._ts.awake() and now - self._slept_at >= _ASLEEP_CLOSE_S:
            self._parked = True                 # cheap resume on wake instead of an idle socket
            self._end_link()
            return
        wait = self._last_send + self._t.keepalive_s - now
        if wait <= 0:                           # refused in a model turn: it just waits a round
            wait = self._t.keepalive_s
            self._spawn(self._send(SendKind.KEEPALIVE))
        self._ka = self._loop.call_later(wait, self._keepalive)

    # ---- mic path -----------------------------------------------------------------------
    def _on_mic(self, pcm: bytes, level: float) -> None:
        """Audio thread. Gate verdict, then the silence gate with preroll and hangover."""
        now = self._clock()
        verdict = self._gate.verdict(now)
        if verdict is Verdict.WAKE:
            wake = self._services.wake
            if wake is not None:
                wake.feed(pcm)
            return
        ptt_closed = verdict is Verdict.SEND and self._ptt and not self._ptt_held
        if verdict is not Verdict.SEND or ptt_closed:
            if ptt_closed and self._open_until:
                self._post(self._enqueue, _END)
            self._open_until = 0.0
            self._preroll.clear()
            return
        loud = level > self._t.speech_level
        if loud:
            if not self._open_until:
                for old in self._preroll:
                    self._post(self._enqueue, (old, False))
                self._preroll.clear()
            self._open_until = now + self._t.hangover_s
        if now < self._open_until:
            self._post(self._enqueue, (pcm, loud))
            return
        if self._open_until:
            self._open_until = 0.0
            self._post(self._enqueue, _END)
        self._preroll.append(pcm)

    def _enqueue(self, item: Any) -> None:
        q = self._micq
        if len(q) >= self._t.mic_backlog:       # drop the oldest audio, never the end marker
            for i, old in enumerate(q):
                if old is not _END:
                    del q[i]
                    break
        q.append(item)
        self._mic_evt.set()

    async def _mic_pump(self) -> None:
        while True:
            await self._mic_evt.wait()
            self._mic_evt.clear()
            while self._micq:
                item = self._micq.popleft()
                now = self._clock()
                if item is _END:
                    await self._send(SendKind.MIC_AUDIO, _END)
                    self._ts.on_user_speech_end(now)
                else:
                    if item[1]:
                        self._ts.on_user_speech(now)
                    await self._send(SendKind.MIC_AUDIO, item[0])
                self._changed()

    # ---- receive path -------------------------------------------------------------------
    def _on_event(self, e: Any) -> None:
        now, ts = self._clock(), self._ts
        if isinstance(e, AudioChunk):
            if self._discard:                   # the tail of a reply the user stopped
                return
            self._model_output()
            out = self._services.audio_out
            if out is None:
                ts.on_model_text(now)
            else:
                ts.on_model_audio(now)
                self._changed()                 # the mic gate shuts before any sound comes out
                out.play(e.pcm)
        elif isinstance(e, OutputText):
            if self._discard:
                return
            self._model_output()
            ts.on_model_text(now)
            frag = e.text
            # The API re-sends the transcript tail across the turns of a tool-using reply.
            if frag != self._last_frag and not (len(frag) >= 12 and frag in self._said):
                self._said += frag
                self._bus.publish(ev.Transcript("alfred", self._said.strip()))
            self._last_frag = frag
        elif isinstance(e, InputText):
            ts.on_user_transcript(now)
            self._heard += e.text
            self._bus.publish(ev.Transcript("user", self._heard.strip()))
        elif isinstance(e, ToolCalls):
            self._model_output()
            ts.on_tool_calls(len(e.calls), now)
            for call in e.calls:
                self._calls[call.id] = call
                fut = self._loop.run_in_executor(
                    self._pool, lambda c=call, ep=ts.epoch, ok=ts.tools_allowed():
                    self._disp.run(c, epoch=ep, tools_allowed=ok))
                self._replies.put_nowait((call, fut))
        elif isinstance(e, ToolCancel):
            for call_id in e.ids:
                if call_id in self._calls:
                    self._cancelled.add(call_id)
                    self._disp.cancel(call_id)
        elif isinstance(e, Interrupted):
            self._interrupt()
            self._discard = False               # what follows belongs to the next turn
        elif isinstance(e, TurnDone):
            self._server_turn = self._discard = False
            self._then_armed = bool(self._then)
            self._finish_lines()
            ts.on_turn_done(now)
        elif isinstance(e, Resumable):
            self._handle = e.handle
        elif isinstance(e, GoAway):
            log.info("server go_away, %.1f s left", e.time_left_s)
            self._go_away = True                # finish the turn if it fits, then resume
            self._loop.call_later(max(e.time_left_s - 1.0, 0.0), self._go_away_now, self._link)
        elif isinstance(e, Usage):
            log.debug("tokens %d", e.total_tokens)
        self._changed()

    def _model_output(self) -> None:
        """First model output of a turn closes the user's line."""
        self._server_turn = True
        if self._heard.strip():
            self._line("user", self._heard)
        self._heard = ""

    def _finish_lines(self) -> None:
        if self._heard.strip():
            self._line("user", self._heard)
        if self._said.strip():
            self._line("alfred", self._said)
        self._heard = self._said = self._last_frag = ""

    def _line(self, role: str, text: str) -> None:
        text = text.strip()
        self._bus.publish(ev.Transcript(role, text, True))
        who = "User" if role == "user" else self._config.assistant_name
        self._lines.append(f"{who}: {text}")
        del self._lines[:-200]

    def _go_away_now(self, link: Any) -> None:
        if self._link is link and self._go_away:
            self._go_away = False
            self._end_link(LinkClosed("go_away", 1001), voluntary=False)

    async def _reply_loop(self, replies: asyncio.Queue) -> None:
        """Answers tool calls in arrival order; a cancelled call is never answered."""
        while True:
            call, fut = await replies.get()
            reply = await fut
            self._calls.pop(call.id, None)
            if call.id in self._cancelled:
                self._cancelled.discard(call.id)
                self._ts.on_tool_done(self._clock())
                self._changed()
                continue
            sent = await self._send(SendKind.TOOL_RESPONSE, call, reply.text, reply.scheduling)
            self._ts.on_tool_done(self._clock())
            res = reply.result
            if res is not None:
                if res.image and sent:          # right after its tool response, same turn
                    await self._send(SendKind.IMAGE, res.image, res.image_note)
                if res.quiet_s > 0:
                    self._hold(res.quiet_s)
                if res.then:
                    self._then, self._then_armed = res.then, False
            if self._disp.suppressed_streak() >= self._t.suppressed_before_reset:
                self._disp.reset_streak()       # the model's context is what is stuck
                self._reconnect("tool loop", True)
            self._changed()

    # ---- state fan-out ------------------------------------------------------------------
    def _changed(self) -> None:
        """After every transition: gate, UI state, devices, the one deadline, the outbox."""
        ts, now = self._ts, self._clock()
        self._gate = ts.gate()
        state = ts.ui_state()
        if state != self._ui:
            self._ui = state
            self._bus.publish(ev.StateChanged(state))
            self._duck(state == "speaking")
        self._devices(ts.want_mic_open() and not self._quit)
        when = ts.next_deadline(now)
        if when != self._armed_for:
            if self._timer is not None:
                self._timer.cancel()
            self._armed_for = when
            self._timer = None if when is None else self._loop.call_later(
                max(when - now, 0.0), self._deadline)
        idle = not ts.model_turn()
        if idle and self._then and self._then_armed:
            then, self._then, self._then_armed = self._then, "", False
            {"sleep": lambda: self._sleep("asked"), "clear_chat": self._clear_chat,
             # the farewell was the reply just spoken
             "shutdown": lambda: self._begin_shutdown(True, goodbye=False)}.get(then, int)()
        if idle and self._go_away and not self._calls:
            self._go_away_now(self._link)
        for event, on in ((self._model_evt, not idle), (self._idle_evt, idle)):
            event.set() if on else event.clear()
        self._pump_outbox(now)

    def _deadline(self) -> None:
        self._timer, self._armed_for = None, None
        now = self._clock()
        fired = self._ts.on_deadline(now)
        if "sleep" in fired:
            self._slept("quiet")
        if "stale_turn" in fired:
            self._server_turn = self._discard = False
            self._then_armed = bool(self._then)
        self._changed()

    def _pump_outbox(self, now: float) -> None:
        box = self._outbox
        for p in (*box.expired(now), *box.dropped()):
            log.warning("prompt dropped unsaid: [%s] %s", p.tag, p.text[:80])
            self._bus.publish(ev.Toast(p.text))
        if self._delivering or not self._online:
            return
        if self._image is not None and self._ts.may_send(SendKind.IMAGE, now):
            image, self._image = self._image, None
            self._spawn(self._deliver(SendKind.IMAGE, True, *image))
        elif len(box) and self._ts.may_send(SendKind.APP_PROMPT, now):
            p = box.pop_ready(now, awake=self._ts.awake())
            if p is not None:
                self._spawn(self._deliver(SendKind.APP_PROMPT, p.tools_allowed, p.wire_text(),
                                          prompt=p))

    async def _deliver(self, kind: SendKind, tools_allowed: bool, *payload: Any,
                       prompt: AppPrompt | None = None) -> bool:
        """One app prompt at a time; the next waits for this one's turn to complete."""
        self._delivering = True
        try:
            sent = await self._send(kind, *payload)
        finally:
            self._delivering = False
        if sent:
            self._ts.on_prompt_sent(self._clock(), tools_allowed)
        elif prompt is not None:                # refused: it stays in the outbox
            self._outbox.put(prompt, self._clock())
        if sent or self._online:
            self._changed()
        return sent

    def _duck(self, speaking: bool) -> None:
        ducker = self._services.ducker
        if ducker is None or speaking == self._ducked:
            return
        if speaking and not self._config.flag("suppress_other_media"):
            return
        self._ducked = speaking                 # may spawn a process: never on the loop
        self._loop.run_in_executor(self._pool, ducker.duck if speaking else ducker.restore)

    def _devices(self, mic_on: bool) -> None:
        """Mic open only while wanted (closed, not ignored); wake listener only while asleep."""
        mic, wake = self._services.audio_in, self._services.wake
        wake_on = mic_on and not self._ts.awake()
        if mic is not None and mic_on != self._mic_open:
            self._mic_open, self._open_until = mic_on, 0.0
            mic.open(self._on_mic) if mic_on else mic.close()
        if wake is not None and wake_on != self._wake_on:
            self._wake_on = wake_on
            wake.start(lambda score: self.wake("wake word")) if wake_on else wake.stop()

    def _drained(self) -> None:
        out = self._services.audio_out
        self._ts.on_drained(self._clock(), min(out.pending_s(), 1.0) or self._t.out_latency_s)
        self._changed()

    # ---- commands (loop thread) ---------------------------------------------------------
    def _say(self, p: AppPrompt) -> None:
        if self._parked:
            self._unpark()
        elif not (self._online or self._connecting):
            self._bus.publish(ev.Toast(p.text))  # offline: shown, never spoken late
            return
        self._outbox.put(p, self._clock())
        self._changed()

    def _user_text(self, text: str, shown: str) -> None:
        text = text.strip()
        if not text:
            return
        self._interrupt()                       # the rest of the reply is not wanted
        self._finish_lines()
        self._ts.on_user_text(self._clock())    # bumps the epoch, wakes
        self._line("user", shown.strip())
        if self._online:
            self._spawn(self._send(SendKind.USER_TEXT, text))
        elif self._parked or self._connecting:
            self._unpark()
            self._stash.append(text)
        else:
            self._bus.publish(ev.Toast("I am offline right now.", "warn"))
        self._changed()

    def _file(self, path: str) -> None:
        name = os.path.basename(path)
        size = os.path.getsize(path) if os.path.isfile(path) else 0
        ext = os.path.splitext(name)[1].lstrip(".").lower()
        self._user_text(
            f"[FILE_UPLOADED] path={path} | name={name} | type={ext} | size={size} bytes | "
            "Briefly tell the user you have the file and ask what to do with it.",
            f"Attached {name}")

    def _queue_image(self, jpeg: bytes, note: str) -> None:
        self._image = (jpeg, note)              # the newest frame replaces an unsent one
        self._changed()

    def _interrupt(self) -> None:
        self._discard = self._server_turn       # drop the rest of a reply still streaming
        if self._services.audio_out is not None:
            self._services.audio_out.flush()
        self._ts.on_interrupted(self._clock())
        self._changed()

    def _sleep(self, reason: str) -> None:
        if self._ts.sleep(self._clock()):
            self._slept(reason)
            self._changed()

    def _slept(self, reason: str) -> None:
        log.info("asleep (%s)", reason)
        self._slept_at = self._clock()
        self._summarise()

    def _wake(self, reason: str) -> None:
        if self._ts.wake(self._clock()):
            log.info("awake (%s)", reason)
            self._unpark()
            self._changed()

    def _unpark(self) -> None:
        if self._parked:
            self._parked = False
            self._nudge.set()

    def _toggle_awake(self) -> None:
        if self._ts.awake():
            self._interrupt()
            self._sleep("manual")
        else:
            self._wake("manual")

    def _set_muted(self, muted: bool) -> None:
        self._ts.set_muted(muted)
        self._bus.publish(ev.MicMuted(bool(muted)))
        self._changed()

    def _ptt_change(self, down: bool) -> None:
        self._ptt_held = bool(down)
        if down:
            self._wake("push to talk")

    def _retry(self, key_saved: bool) -> None:
        self._key_saved = self._key_saved or key_saved
        self._policy.retry_now()
        self._parked = False
        self._nudge.set()
        if key_saved and self._online:
            self._reconnect("api key", False)

    def _config_changed(self, keys: frozenset) -> None:
        if "wake_word_enabled" in keys:
            self._ts.set_wake_enabled(self._config.flag("wake_word_enabled"))
            self._unpark()
        if "push_to_talk_enabled" in keys:
            self._ptt = self._config.flag("push_to_talk_enabled")
        if "input_device" in keys and self._mic_open:
            self._services.audio_in.reopen()    # a device change never reconnects Gemini
        if "output_device" in keys and self._services.audio_out is not None:
            self._services.audio_out.reopen()
        if keys & _RECONNECT_KEYS:              # the voice is baked into a resumed session
            self._reconnect("settings", "voice_name" in keys)
        self._changed()

    def _reconnect(self, reason: str, fresh: bool) -> None:
        log.info("reconnect (%s, fresh=%s)", reason, fresh)
        self._fresh = self._fresh or fresh
        if self._online:
            self._end_link()
        elif fresh:
            self._handle = None

    def _clear_chat(self) -> None:
        self._lines.clear()
        self._bus.publish(ev.ChatCleared())
        self._reconnect("clear chat", True)

    def _hold(self, seconds: float) -> None:
        self._outbox.hold(self._clock() + seconds)
        self._loop.call_later(seconds, self._changed)

    # ---- shutdown and memory ------------------------------------------------------------
    def _begin_shutdown(self, own: bool, *, goodbye: bool = True) -> None:
        self._from_bus = self._from_bus or not own
        if not self._shutdown_started:
            self._shutdown_started = True
            self._spawn(self._shutdown(goodbye))

    async def _shutdown(self, goodbye: bool) -> None:
        t, ts = self._t, self._ts
        summary = self._summarise()
        if self._online and ts.awake():
            if goodbye and not self._delivering and await self._deliver(
                    SendKind.APP_PROMPT, False, _GOODBYE.wire_text()):
                await self._pause(t.goodbye_start_s, self._model_evt)
            await self._pause(t.goodbye_finish_s, self._idle_evt)
        if summary is not None:
            await asyncio.wait([summary], timeout=t.goodbye_finish_s)
        self._quit = True
        self._nudge.set()
        self._end_link()
        self._changed()

    def _summarise(self) -> asyncio.Future | None:
        """Session summary into long-term memory; the conversation log starts over."""
        llm, memory = self._services.llm, self._services.memory
        if llm is None or memory is None or len(self._lines) < 3:
            return None
        lines, self._lines = self._lines, []
        prompt = _SUMMARY + "\n".join(lines[-40:])

        def work() -> None:
            text = llm.text(prompt, tier="smart", timeout_s=30.0)
            if text:
                memory.add_session_summary(text)
        return self._loop.run_in_executor(self._pool, work)

    # ---- plumbing -----------------------------------------------------------------------
    def _post(self, fn: Callable[..., Any], *args: Any) -> None:
        loop = self._loop
        if loop is None:
            self._early.append((fn, args))
        else:
            try:
                loop.call_soon_threadsafe(fn, *args)
            except RuntimeError:                # loop already closed at exit
                pass

    def _spawn(self, coro: Coroutine) -> None:
        task = asyncio.ensure_future(coro)
        self._tasks.add(task)
        task.add_done_callback(self._reap)

    def _reap(self, task: asyncio.Future) -> None:
        self._tasks.discard(task)
        if not task.cancelled() and task.exception() is not None:
            log.error("session task failed", exc_info=task.exception())

    async def _pause(self, delay: float | None, event: asyncio.Event | None = None) -> None:
        """Wait for the delay or the event; by default a nudge (key saved, retry, wake, quit)."""
        if event is None:
            event = self._nudge
            event.clear()
        try:
            await asyncio.wait_for(event.wait(), delay)
        except asyncio.TimeoutError:
            pass

    def _status(self, status: str, detail: str = "", retry_in_s: float = 0.0) -> None:
        self._bus.publish(ev.LinkStatus(status, detail, retry_in_s))
