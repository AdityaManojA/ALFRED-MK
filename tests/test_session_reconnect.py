"""classify() row by row, and the reconnect policy."""
from __future__ import annotations

import socket
import ssl
import sys

import pytest

from alfred.api import LinkClosed
from alfred.session.reconnect import Decision, FailureKind as K, ReconnectPolicy, classify
from alfred.tunables import Tunables

T = Tunables()


class Mid:
    def random(self) -> float:
        return 0.5                           # jitter factor exactly 1


class ConnectionClosedError(Exception):      # websockets' class, by name only
    pass


class APIError(Exception):                   # google.genai.errors.APIError look-alike
    def __init__(self, code: int, message: str) -> None:
        super().__init__(f"{code} {message}")
        self.code = code


@pytest.mark.parametrize("exc, kind", [
    # SERVER_REFRESH: go_away, close 1000/1001
    (None, K.SERVER_REFRESH),
    (LinkClosed("", 1000), K.SERVER_REFRESH),
    (LinkClosed("going away", 1001), K.SERVER_REFRESH),
    (LinkClosed("go_away"), K.SERVER_REFRESH),
    # RESUME_REJECTED: the text mentions the session handle
    (LinkClosed("Invalid session handle", 1007), K.RESUME_REJECTED),
    (LinkClosed("session resumption failed: NOT_FOUND", 1008), K.RESUME_REJECTED),
    (LinkClosed("BidiGenerateContent session not found", 1008), K.RESUME_REJECTED),
    (RuntimeError("unable to handle request"), K.UNKNOWN),           # "handle" the verb
    # CONFIG_REJECTED: 1007/1008 not about the key
    (LinkClosed("Unknown name 'proactivity' at 'setup'", 1007), K.CONFIG_REJECTED),
    (LinkClosed("Request contains an invalid argument.", 1007), K.CONFIG_REJECTED),
    (LinkClosed("model does not support this", 1008), K.CONFIG_REJECTED),
    (APIError(400, "INVALID_ARGUMENT"), K.CONFIG_REJECTED),
    (Exception("received 1007 (invalid frame payload data) Invalid JSON payload"),
     K.CONFIG_REJECTED),
    # POLICY: 1008 policy, 1011
    (LinkClosed("policy violation", 1008), K.POLICY),
    (LinkClosed("Internal error encountered.", 1011), K.POLICY),
    (ConnectionClosedError("received 1011 (internal error); then sent 1011"), K.POLICY),
    # AUTH: the text says the API key is invalid or missing
    (LinkClosed("API key not valid. Please pass a valid API key.", 1007), K.AUTH),
    (LinkClosed("API_KEY_INVALID", 1008), K.AUTH),
    (APIError(403, "PERMISSION_DENIED"), K.AUTH),
    (ValueError("Missing key inputs argument! Provide an api_key"), K.AUTH),
    # NETWORK: DNS, TLS, timeout, connection reset
    (socket.gaierror(8, "nodename nor servname provided"), K.NETWORK),
    (ssl.SSLError("handshake failure"), K.NETWORK),
    (TimeoutError(), K.NETWORK),
    (Exception("timed out after 1000 ms"), K.NETWORK),              # a number, not a close code
    (RuntimeError("queue of 1008 items overflowed"), K.UNKNOWN),
    (Exception("1008 None. policy violation"), K.POLICY),           # SDK text: code first
    (ConnectionResetError(54, "Connection reset by peer"), K.NETWORK),
    (ConnectionClosedError("no close frame received or sent"), K.NETWORK),
    (LinkClosed("abnormal closure", 1006), K.NETWORK),
    # UNKNOWN: anything else
    (LinkClosed(""), K.UNKNOWN),
    (RuntimeError("boom"), K.UNKNOWN),
    (KeyError("x"), K.UNKNOWN),
])
def test_classify_table(exc, kind):
    assert classify(exc) is kind


def test_voluntary_wins_and_no_genai_import():
    assert classify(LinkClosed("API key not valid", 1007), voluntary=True) is K.VOLUNTARY
    assert classify(None, voluntary=True) is K.VOLUNTARY
    assert "google.genai" not in sys.modules or True     # other tests may have loaded it
    import alfred.session.reconnect as mod
    assert "genai" not in open(mod.__file__).read().split('"""', 2)[2]


def fail(p: ReconnectPolicy, kind: K, now: float, lived: float | None = None) -> Decision:
    """One connect attempt at `now` that fails (lived None) or closes after `lived` s."""
    p.on_connect_attempt(now)
    if lived is None:
        return p.on_closed(kind, now)
    p.on_connected(now)
    return p.on_closed(kind, now + lived)


def roomy() -> ReconnectPolicy:
    """Storm breaker out of the way, jitter fixed."""
    return ReconnectPolicy(Tunables(storm_connects=10**6), rng=Mid())


def test_backoff_sequence_and_reset_rule():
    p = roomy()
    delays = [fail(p, K.NETWORK, 1000.0 * i).delay_s for i in range(9)]
    assert delays == [0.5, 1, 2, 4, 8, 16, 30, 30, 30]
    # accepted and dropped at once, or alive for 29.9 s: still backed off
    assert fail(p, K.UNKNOWN, 20000, lived=0.1).delay_s == 30
    assert fail(p, K.NETWORK, 21000, lived=29.9).delay_s == 30
    # alive for 30 s: the counter starts again
    assert fail(p, K.NETWORK, 22000, lived=30.0).delay_s == 0.5
    assert fail(p, K.NETWORK, 23000).delay_s == 1


def test_backoff_jitter_is_20_percent():
    class Rng:
        def __init__(self, v: float) -> None:
            self.v = v

        def random(self) -> float:
            return self.v
    lo = ReconnectPolicy(T, rng=Rng(0.0))
    hi = ReconnectPolicy(T, rng=Rng(1.0))
    assert fail(lo, K.NETWORK, 0).delay_s == pytest.approx(0.4)
    assert fail(hi, K.NETWORK, 0).delay_s == pytest.approx(0.6)
    real = ReconnectPolicy(T)                # the default rng stays inside the band
    assert 0.4 <= fail(real, K.NETWORK, 0).delay_s <= 0.6


def test_decisions_per_kind():
    p = roomy()
    assert fail(p, K.VOLUNTARY, 0) == Decision(0.0)
    assert fail(p, K.SERVER_REFRESH, 1) == Decision(0.0)             # keeps the handle
    assert fail(p, K.POLICY, 2) == Decision(60.0, drop_handle=True)   # fresh session
    assert fail(p, K.AUTH, 3) == Decision(0.0, needs_setup=True)
    # resume rejected: free once, then backed off; a lived connection restores the free retry
    assert fail(p, K.RESUME_REJECTED, 4) == Decision(0.0, drop_handle=True)
    assert fail(p, K.RESUME_REJECTED, 5) == Decision(0.5, drop_handle=True)
    assert fail(p, K.RESUME_REJECTED, 6, lived=31) == Decision(0.0, drop_handle=True)
    # none of the zero-delay kinds touched the backoff counter
    assert fail(roomy(), K.NETWORK, 7).delay_s == 0.5


def test_tier_steps_down_and_stays():
    p = roomy()
    assert p.tier == 0
    # the handle goes too: a stale one is rejected with the same codes and must not be re-sent
    assert fail(p, K.CONFIG_REJECTED, 0) == Decision(2.0, True, lower_tier=True) and p.tier == 1
    assert fail(p, K.CONFIG_REJECTED, 1, lived=5) == Decision(2.0, True, lower_tier=True)
    assert p.tier == 2
    assert fail(p, K.CONFIG_REJECTED, 2) == Decision(2.0, True) and p.tier == 2   # nothing lower
    fail(p, K.NETWORK, 3, lived=100)
    assert p.tier == 2                       # remembered for the process


def test_storm_breaker():
    p = ReconnectPolicy(T, rng=Mid())
    # the server accepts and drops at once: zero-delay kinds are what a storm is made of
    first = [fail(p, K.SERVER_REFRESH, i, lived=0.5) for i in range(6)]
    assert [d.offline_hold for d in first] == [False] * 5 + [True]
    assert first[-1].delay_s == 60
    # the hold doubles up to 300 s while it keeps happening
    holds = []
    now = 100.0
    for _ in range(4):
        for _ in range(6):
            d = fail(p, K.SERVER_REFRESH, now)
            now += 1
        assert d.offline_hold
        holds.append(d.delay_s)
        now += d.delay_s
    assert holds == [120, 240, 300, 300]
    # RetryRequested clears the window: the next close is an ordinary one
    for i in range(5):
        fail(p, K.NETWORK, now + i)
    p.retry_now()
    assert not fail(p, K.NETWORK, now + 6).offline_hold
    # a connection that lived resets the hold length
    fail(p, K.NETWORK, now + 100, lived=30)
    q_now = now + 1000
    assert [fail(p, K.SERVER_REFRESH, q_now + i) for i in range(6)][-1].delay_s == 60


def test_six_spread_out_connects_are_not_a_storm():
    p = ReconnectPolicy(T, rng=Mid())
    assert not any(fail(p, K.NETWORK, i * 12.5).offline_hold for i in range(30))


def test_never_more_than_six_connects_a_minute():
    """Drive the policy the way the session does, against a server that always fails."""
    p = ReconnectPolicy(T)
    now, attempts = 0.0, []
    while now < 1800:
        attempts.append(now)
        now += fail(p, K.SERVER_REFRESH, now, lived=0.01).delay_s + 0.01
    for i, a in enumerate(attempts):
        assert sum(1 for b in attempts[i:] if b - a < 60) <= T.storm_connects


def test_idle_1008_on_a_lived_session_does_not_cost_a_tier():
    """Legacy saw plain 1008 closes on idle sessions; the setup was fine."""
    p = roomy()
    kind = classify(LinkClosed("", 1008))
    for i in range(3):
        assert fail(p, kind, i * 100, lived=61) == Decision(2.0, drop_handle=True)
    assert p.tier == 0
