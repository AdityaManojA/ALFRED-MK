"""TurnState: transitions, the send table, the mic gate and the single deadline."""
from __future__ import annotations

import random

import pytest

from alfred import bus
from alfred.session.state import GateView, SendKind, Turn, TurnState, Verdict
from alfred.tunables import Tunables

T = Tunables()
APP, MIC = SendKind.APP_PROMPT, SendKind.MIC_AUDIO


def online(wake_enabled: bool = False, now: float = 0.0) -> TurnState:
    s = TurnState(T, wake_enabled=wake_enabled)
    s.on_connecting(now)
    s.on_connected(now)
    s.wake(now)
    return s


def spoken_reply(s: TurnState, now: float) -> float:
    """A full model turn with audio; returns the time the echo tail ends."""
    s.on_model_audio(now)
    s.on_turn_done(now + 1)
    s.on_drained(now + 2, 0.08)
    return now + 2 + 0.08 + T.echo_tail_s


def test_gate_verdict_order():
    base = dict(muted=False, awake=True, wake_enabled=True, model_turn=False,
                echo_until=0.0, hold_until=0.0)
    v = lambda **kw: GateView(**{**base, **kw}).verdict(10.0)  # noqa: E731
    assert v() is Verdict.SEND
    # 1 muted beats everything
    assert v(muted=True, awake=False) is Verdict.DROP
    # 2 asleep: wake thread if the wake word is on, else nothing; beats model turn and echo
    assert v(awake=False, model_turn=True, echo_until=99) is Verdict.WAKE
    assert v(awake=False, wake_enabled=False) is Verdict.DROP
    # 3 model speaking or echo tail
    assert v(model_turn=True) is Verdict.DROP
    assert v(echo_until=10.1) is Verdict.DROP
    assert v(echo_until=10.0) is Verdict.SEND
    # 4 reply-incoming hold
    assert v(hold_until=10.1) is Verdict.DROP


def test_epoch_only_from_real_user_input():
    s = online()
    s.on_user_speech(1)
    assert s.epoch == 0
    s.on_user_transcript(1.1)
    s.on_user_transcript(1.2)                # later fragments of the same turn
    assert s.epoch == 1
    s.on_model_audio(2)
    s.on_user_transcript(2.1)                # a late fragment while the model answers
    s.on_tool_calls(2, 3)
    s.on_tool_done(4)
    s.on_tool_done(4)
    s.on_model_text(5)
    s.on_turn_done(6)
    s.on_drained(7, 0.08)
    s.on_prompt_sent(9, False)
    s.on_model_audio(10)
    s.on_interrupted(11)
    s.on_disconnected(12)
    s.on_connecting(13)
    s.on_connected(13)
    s.on_deadline(500)
    assert s.epoch == 1
    s.wake(600)
    s.on_user_transcript(601)                # a new turn
    assert s.epoch == 2
    s.on_user_text(602)
    assert s.epoch == 3


def test_ui_state_is_derived_and_valid():
    s = TurnState(T, wake_enabled=True)
    seen = [s.ui_state()]
    s.on_connecting(0); seen.append(s.ui_state())
    s.on_connected(0); seen.append(s.ui_state())
    s.wake(0); seen.append(s.ui_state())
    s.on_user_speech(1); seen.append(s.ui_state())
    s.on_model_text(2); seen.append(s.ui_state())
    s.on_model_audio(2); seen.append(s.ui_state())
    s.on_tool_calls(1, 3); seen.append(s.ui_state())
    s.set_muted(True); seen.append(s.ui_state())
    assert seen == ["offline", "initialising", "sleeping", "idle", "listening", "thinking",
                    "speaking", "thinking", "muted"]
    assert set(seen) <= set(bus.STATES)
    assert not s.want_mic_open()
    s.set_muted(False)
    assert s.want_mic_open()
    s.set_wake_enabled(False)
    s.sleep(4)
    assert not s.want_mic_open()             # asleep with the wake word off: stream closed


def test_turn_transitions():
    s = online()
    s.on_user_speech(1)
    assert s.turn is Turn.USER
    s.on_model_audio(2)
    assert s.turn is Turn.MODEL
    s.on_tool_calls(2, 3)
    assert s.turn is Turn.TOOL
    s.on_tool_done(4)
    assert s.turn is Turn.TOOL               # one call still open
    s.on_tool_done(5)
    assert s.turn is Turn.MODEL
    s.on_turn_done(6)
    assert s.model_turn()                    # speaker still playing
    s.on_drained(7, 0.08)
    assert s.turn is Turn.QUIET
    # a server Interrupted or TurnDone that arrives after typed text must not end the user turn
    s.on_model_audio(8)
    s.on_user_text(9)
    assert s.turn is Turn.USER
    s.on_interrupted(9.1)
    s.on_turn_done(9.2)
    assert s.turn is Turn.USER
    # disconnect clears the turn, keeps presence and epoch
    epoch = s.epoch
    s.on_disconnected(10)
    assert (s.turn, s.awake(), s.epoch, s.ui_state()) == (Turn.QUIET, True, epoch, "offline")


def test_app_prompt_refused_until_foreground_idle():
    s = online()
    assert s.may_send(APP, 1)
    # user speech and the quiet gap after it
    s.on_user_speech(1)
    assert not s.may_send(APP, 1.1)
    s.on_user_speech_end(1.2)
    assert not s.may_send(APP, 5)            # still the user's turn: a reply is coming
    # model turn without and with audio
    s.on_model_text(5)
    assert not s.may_send(APP, 5.1)
    s.on_model_audio(5.2)
    assert not s.may_send(APP, 5.3)
    # tool running
    s.on_tool_calls(1, 6)
    assert not s.may_send(APP, 6.1)
    s.on_tool_done(7)
    assert not s.may_send(APP, 7.1)
    # turn complete but the speaker is still playing
    s.on_turn_done(8)
    assert not s.may_send(APP, 8.5)
    # echo tail = output latency + echo_tail_s after the drain
    s.on_drained(9, 0.08)
    assert s.gate().echo_until == pytest.approx(9 + 0.08 + T.echo_tail_s)
    assert not s.may_send(APP, 9.3)
    assert not s.may_send(MIC, 9.3)
    assert s.may_send(APP, 9.34) and s.may_send(MIC, 9.34)
    # one prompt in flight at a time, until its turn completes
    s.on_prompt_sent(10, False)
    assert not s.may_send(APP, 10.1) and not s.tools_allowed()
    s.on_model_text(11)
    s.on_turn_done(12)
    assert s.may_send(APP, 12.1) and s.tools_allowed()
    # an interrupted tool keeps prompts out until it is answered
    s.on_tool_calls(1, 13)
    s.on_interrupted(13.5)
    assert not s.may_send(APP, 14)
    s.on_tool_done(15)
    assert s.may_send(APP, 15.1)
    # offline
    s.on_disconnected(16)
    assert not any(s.may_send(k, 17) for k in SendKind)


def test_speaker_dry_before_turn_done_and_interrupt_tail():
    s = online()
    s.on_model_audio(1)
    s.on_drained(2, 0.08)                    # short reply already played
    assert s.model_turn()
    s.on_turn_done(2.1)
    assert s.turn is Turn.QUIET and s.gate().echo_until == pytest.approx(2.33)
    s.on_model_audio(5)
    s.on_interrupted(6)                      # flushed: only the device buffer is left
    assert s.gate().echo_until == pytest.approx(6 + T.out_latency_s + T.echo_tail_s)


def test_other_send_kinds():
    s = online()
    assert s.may_send(SendKind.KEEPALIVE, 1) and s.may_send(SendKind.IMAGE, 1)
    s.on_model_audio(2)
    assert not s.may_send(SendKind.KEEPALIVE, 2.1)      # never silence into a model turn
    assert not s.may_send(SendKind.IMAGE, 2.1)
    assert s.may_send(SendKind.USER_TEXT, 2.1)          # the session interrupts first
    s.on_tool_calls(1, 3)
    assert s.may_send(SendKind.TOOL_RESPONSE, 3.1)
    s.on_tool_done(4)
    assert s.may_send(SendKind.IMAGE, 4.1)              # right after its tool response
    s.on_model_audio(5)
    assert not s.may_send(SendKind.IMAGE, 5.1)


def test_reply_hold_and_mic():
    s = online()
    s.on_user_speech(1)
    assert s.may_send(MIC, 1.1)
    s.on_user_speech_end(2)
    assert not s.may_send(MIC, 2.4)
    assert s.next_deadline(2.1) == pytest.approx(2 + T.reply_hold_s)
    assert s.on_deadline(2.5) == ["hold_over"]
    assert s.may_send(MIC, 2.5)
    s.sleep(3)
    assert not s.may_send(MIC, 3.1) and s.gate().verdict(3.1) is Verdict.DROP
    s.set_wake_enabled(True)
    s.sleep(3)
    assert s.gate().verdict(3.1) is Verdict.WAKE


def test_auto_sleep_only_with_wake_word():
    s = online(wake_enabled=False)
    assert s.next_deadline(0) is None        # nothing pending: no timer at all
    s = online(wake_enabled=True)
    assert s.next_deadline(0) == pytest.approx(T.auto_sleep_s)
    assert s.on_deadline(14.9) == [] and s.awake()
    assert s.on_deadline(15.0) == ["sleep"] and not s.awake()
    assert s.next_deadline(15.0) is None
    assert s.wake(100) and not s.wake(100)
    s.on_user_speech(101)                    # activity moves it: now the stale-turn timer
    assert s.next_deadline(101) == pytest.approx(101 + T.stale_turn_s)
    end = spoken_reply(s, 102)
    assert s.on_deadline(end) == ["echo_over"]
    assert s.next_deadline(end) == pytest.approx(104 + T.auto_sleep_s)
    s.on_user_text(110)                      # typed text wakes and is activity
    s.sleep(111)
    s.on_user_text(112)
    assert s.awake() and s.epoch == 2


def test_wake_holdoff():
    t = Tunables(auto_sleep_s=1.0, wake_holdoff_s=3.0)
    s = TurnState(t, wake_enabled=True)
    s.on_connected(0)
    s.wake(10)
    assert s.next_deadline(10) == pytest.approx(13.0)


def test_stale_turns():
    s = online()
    s.on_user_speech(1)
    assert s.on_deadline(20.9) == []
    assert s.on_deadline(21) == ["stale_turn"] and s.turn is Turn.QUIET
    s.on_model_text(30)
    s.on_model_text(40)                      # every server event pushes it back
    assert s.next_deadline(40) == pytest.approx(60)
    assert s.on_deadline(60) == ["stale_turn"] and s.turn is Turn.QUIET
    s.on_tool_calls(1, 70)                   # a running tool gets its timeout on top
    assert s.next_deadline(70) == pytest.approx(70 + T.tool_timeout_s + T.stale_turn_s)
    assert s.on_deadline(120) == ["stale_turn"] and s.may_send(APP, 121)
    s.on_model_audio(130)                    # drain that never arrives
    s.on_turn_done(131)
    assert s.next_deadline(131) == pytest.approx(131 + T.out_queue_s + T.stale_turn_s)
    assert s.on_deadline(181) == ["stale_turn"] and not s.model_turn()


def test_prompt_cap():
    s = online()
    s.on_prompt_sent(1, False)
    assert s.next_deadline(1) == pytest.approx(1 + T.prompt_turn_cap_s)
    assert s.on_deadline(121) == ["prompt_cap"]
    assert s.may_send(APP, 121) and s.tools_allowed()
    s.on_prompt_sent(200, False)
    s.on_user_transcript(201)                # a real request may use tools again
    assert s.tools_allowed()


def test_exactly_one_deadline_and_it_always_advances():
    s = online(wake_enabled=True)
    s.on_user_speech(1)
    s.on_user_speech_end(2)                  # hold and stale turn both pending
    s.on_prompt_sent(2, True)                # and a prompt cap
    names: list[str] = []
    now = 2.0
    for _ in range(20):
        nxt = s.next_deadline(now)
        if nxt is None:
            break
        assert isinstance(nxt, float) and nxt >= now      # one time, never behind us
        now = nxt
        fired = s.on_deadline(now)
        assert fired, "a due deadline must fire, or the timer would spin"
        names += fired
    assert names == ["hold_over", "stale_turn", "sleep"]
    assert s.next_deadline(now) is None
    assert set(names) <= {"sleep", "stale_turn", "echo_over", "hold_over", "prompt_cap"}


def test_seconds_since_user():
    s = TurnState(T)
    assert s.seconds_since_user(5) == 0.0
    s.on_connecting(10)
    assert s.seconds_since_user(70) == 60    # counted from boot until the user says something
    s.on_user_text(100)
    assert s.seconds_since_user(101.5) == 1.5


@pytest.mark.parametrize("seed", range(200))
def test_random_interleaving_never_sends_into_a_model_turn(seed: int):
    """An independent shadow of what the server and speaker are doing; whatever the
    order of events, no app prompt and no mic audio may go out meanwhile."""
    rng = random.Random(seed)
    s = TurnState(T, wake_enabled=rng.random() < 0.5)
    now, generating, playing, online_ = 0.0, False, False, False
    tools = 0
    ops = ["connect", "disconnect", "speech", "speech_end", "transcript", "text", "audio",
           "mtext", "tools", "tool_done", "interrupt", "turn_done", "drained", "prompt",
           "sleep", "wake", "mute", "deadline", "deadline", "audio", "turn_done"]
    for _ in range(120):
        now += rng.choice((0.0, 0.01, 0.1, 0.3, 1.0, 4.0))
        op = rng.choice(ops)
        if op == "connect":
            s.on_connecting(now); s.on_connected(now); online_ = True
        elif op == "disconnect":
            s.on_disconnected(now); online_ = generating = False; tools = 0
        elif op == "speech":
            s.on_user_speech(now)
        elif op == "speech_end":
            s.on_user_speech_end(now)
        elif op == "transcript":
            s.on_user_transcript(now)
        elif op == "text":
            s.on_user_text(now); generating = playing = False     # session flushed the speaker
        elif op == "audio":
            s.on_model_audio(now); generating = playing = True
        elif op == "mtext":
            s.on_model_text(now); generating = True
        elif op == "tools":
            s.on_tool_calls(2, now); generating = True; tools += 2
        elif op == "tool_done":
            s.on_tool_done(now); tools = max(tools - 1, 0)
        elif op == "interrupt":
            s.on_interrupted(now); generating = playing = False
        elif op == "turn_done":
            s.on_turn_done(now)
            generating = generating and tools > 0   # the replies to open calls continue the turn
        elif op == "drained":
            s.on_drained(now, 0.08); playing = False
        elif op == "prompt":
            if s.may_send(APP, now):
                s.on_prompt_sent(now, False)
        elif op == "sleep":
            s.sleep(now)
        elif op == "wake":
            s.wake(now)
        elif op == "mute":
            s.set_muted(rng.random() < 0.3)
        elif op == "deadline":
            nxt = s.next_deadline(now)
            if nxt is not None:
                now = max(now, nxt)
                if "stale_turn" in s.on_deadline(now):
                    generating = playing = False; tools = 0       # the documented escape
        busy = generating or playing or tools > 0
        if busy or not online_:
            assert not s.may_send(APP, now), (seed, op, s.turn)
        if generating or playing:
            assert s.model_turn(), (seed, op)
            assert not s.may_send(MIC, now), (seed, op)
            assert s.gate().verdict(now) is not Verdict.SEND
        assert s.ui_state() in bus.STATES
        nxt = s.next_deadline(now)
        assert nxt is None or isinstance(nxt, float)
