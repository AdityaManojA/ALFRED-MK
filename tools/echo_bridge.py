"""Use an Amazon Echo (running hassmic, echo-dot-assist) as ALFRED's microphone and speaker.

The Echo hears its wake word itself ("Alexa"), streams what follows here over the
Wyoming satellite protocol, and this bridge hands it to ALFRED's dashboard
(/ws/audio), where it goes into the Gemini Live session like the phone
microphone does. ALFRED's spoken reply comes back the same way and plays on the
Echo; while the Echo has the floor the PC's speakers stay quiet.

    Echo (hassmic, PROTO=wyoming, TCP 16700)
        <->  this bridge  <->  ALFRED dashboard /ws/audio (PORT 8000)  <->  Gemini Live

One-time pairing, with a key from ALFRED's "Remote Control" button:

    python tools/echo_bridge.py --alfred https://127.0.0.1:8000 --pair ABC123

Then, every time:

    python tools/echo_bridge.py --echo 192.168.68.58

Only the standard library and `websockets` (installed with google-genai).
"""
from __future__ import annotations

import os

# One math thread each: OpenBLAS, OpenMP and MKL otherwise reserve buffers per core (~450 MB
# here) for work this bridge does in tiny pieces. Before numpy / onnxruntime / Whisper load.
for _v in ("OPENBLAS_NUM_THREADS", "OMP_NUM_THREADS", "MKL_NUM_THREADS"):
    os.environ.setdefault(_v, "1")
# Whisper (the wake word check) without Intel MKL: MKL reserved ~720 MB on load; the other backend
# ~150 MB, 0.1 s slower per 1.5 s check, same transcripts (measured 2026-12-12)
os.environ.setdefault("CT2_USE_MKL", "0")
# Whisper tiny.en is already in the Hugging Face cache: no check with huggingface.co at each start
os.environ.setdefault("HF_HUB_OFFLINE", "1")

import argparse
import array
import asyncio
import collections
import json
import logging
import os
import re
import ssl
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

try:                                    # websockets >= 13
    from websockets.asyncio.client import connect as ws_connect
except ImportError:                     # older websockets
    from websockets import connect as ws_connect  # type: ignore

log = logging.getLogger("echo_bridge")
ECHO_SILENT_S = 30.0    # no event from the Echo this long: the link is dead, reconnect
# After a request ends (our "transcript" ends the Echo's stream) the Echo may not start listening
# for the wake word again until it gets a fresh link (measured 2026-12-15: run-satellite, describe
# or pong on the same link did nothing). No audio this long after a request: reconnect now
ECHO_RESUME_S = 2.0     # the wake word is deaf until then: keep it short


def _keep_request(chunks: list[bytes]) -> None:
    """The last 10 questions as sent to ALFRED, in data/echo_requests: to hear what Gemini got."""
    try:
        import wave
        d = Path(__file__).resolve().parent.parent / "data" / "echo_requests"
        d.mkdir(parents=True, exist_ok=True)
        for old in sorted(d.glob("*.wav"))[:-9]:
            old.unlink()
        with wave.open(str(d / f"{time.strftime('%H%M%S')}.wav"), "wb") as w:
            w.setnchannels(1); w.setsampwidth(2); w.setframerate(MIC_RATE)
            w.writeframes(b"".join(chunks))
    except Exception as e:
        log.debug("could not keep the request: %s", e)


class EchoNotResumed(ConnectionError):
    """The Echo's wake stream did not come back after a request: reconnect at once."""

WYOMING_VERSION = "1.5.4"
ECHO_PORT = 16700
MIC_RATE = 16000                        # what the Echo sends
REPLY_RATE = 24000                      # what Gemini Live (and so ALFRED) says

FIRST_REPLY_S = 20.0    # no reply this long after the question ended: none is coming (a web
                        # search with Gemini's search over quota takes ~10 s)
SHORT_WAIT_S = 2.0      # a short phrase then this much quiet: it was the question ("go to sleep")
REPLY_GAP_S = 4.0       # a reply's audio stopped this long without turn_end: it ended
FOLLOW_ON_S = 1.5       # after a reply, more audio in this time is the same answer
                        # (a tool call's turn: "let me check" ... the result)
PLAYED_WAIT_S = 30.0    # longest we wait for the Echo to finish playing
END_SILENCE_S = 0.8     # quiet this long after speech: the user has finished
MAX_LISTEN_S = 10.0     # stop listening after this long whatever the level
SPEECH_MIN = 400        # speech is louder than this (s16 peak; the Echo's quiet is ~10-70)
BUFFER_WALL_S = 1.0     # the Echo's buffered audio has all arrived by then
GAP_S = 0.2             # speech after this much quiet starts the question...
WAKE_TAIL_S = 0.7       # ...as does speech longer than "Alexa" running on past the wake
PREFIX_CHUNKS = 5       # ~0.3 s (64 ms chunks) sent from before the question's start
MIN_QUESTION_S = 0.5    # less loud audio than this before a pause is the wake word's tail, not a
                        # question: held back, and the bridge keeps waiting for the question
QUIET_FRACTION = 0.15  # once talking, quieter than this share of the loudest speech counts as
                        # quiet, so a noisy room (fan, TV) still ends the question
PLAY_MARGIN_S = 0.4    # follow-up: the Echo's reply is taken to end this long after its audio ran out
# The Dot's speaker takes a moment to start: a reply's first words were lost. It opens on silence
LEAD_IN_S = 0.35
# The wake model flags "Alfred" while it is still being said (up to ~0.4 s before its end): the
# check waits this long so its clip holds the whole word. Clipped, Whisper heard '' or "I feel..."
CHECK_WAIT_S = 0.5
MODEL_SURE = 0.35         # needs no Whisper (see SaidAlfred). At 0.15 room audio (a German video) woke it at 0.16-0.32
# Cutting in while the Echo speaks. Its mic hears its own reply, so only a clear, loud voice
# counts: louder than BARGE_MIN and BARGE_X times the loudest the Echo heard of itself, BARGE_RUN
# chunks in a row. Replies are sent only LEAD_S ahead, so stopping is that quick.
LEAD_S = 0.8
# Measured 2026-12-13 (Dot 2, echo cancelling on, volume 100 %): its own 30 s reply peaked at
# 2437, median 465; the first moments of a reply ran higher (7774) while its echo canceller settled
# Loudness alone cut replies short: on 2026-12-13 evening the Dot heard its own short replies at up
# to 13000 (median 1500), louder than a voice had been that morning. Off unless set; "Alfred" said
# over a reply (_woke) is the way to cut in
BARGE_MIN = int(os.environ.get("ECHO_BARGE_MIN", "99999"))   # 99999: never (to measure)
BARGE_SETTLE = 16       # chunks (~1 s) at a reply's start are ignored: the canceller settles
BARGE_X = 2.0           # times the loudest the Echo has heard itself in this reply
BARGE_RUN = 6           # ~0.4 s

TOKEN_FILE = Path.home() / ".alfred_echo_bridge.json"
ECHO_PAGE_PORT = 28931      # hassmic's settings page: with ECHO_PORT, marks a hassmic Echo
LAST_ECHO_FILE = Path(__file__).resolve().parent.parent / "data" / "echo_address.txt"
FIND_AFTER = 1              # failed connects before looking for the Echo on the network
ADB = Path.home() / "Library/Android/sdk/platform-tools/adb"


def echo_over_usb() -> bool:
    """The Echo on this Mac's data cable: carry its link over USB (adb forward to 127.0.0.1),
    which works on any Wi-Fi, even one the Echo has never joined."""
    try:
        out = subprocess.run([str(ADB), "devices"], capture_output=True, text=True, timeout=10).stdout
        if not any(l.endswith("\tdevice") and ":" not in l for l in out.splitlines()[1:]):
            return False
        return subprocess.run([str(ADB), "forward", "tcp:16700", "tcp:16700"],
                              capture_output=True, timeout=10).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


def _my_address() -> str | None:
    """This Mac's address on the current network (no packet is sent)."""
    import socket
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as so:
            so.connect(("10.255.255.255", 1))
            return so.getsockname()[0]
    except OSError:
        return None


SCAN_CONCURRENCY = 128      # connects in flight at once: 254 together fail on a busy or small-limit host


async def _port_open(host: str, port: int, timeout: float = 2.5) -> bool:
    try:
        _, w = await asyncio.wait_for(asyncio.open_connection(host, port), timeout)
        w.close()
        return True
    except (OSError, asyncio.TimeoutError):
        return False


async def find_echo(near: str, port: int = ECHO_PORT) -> str | None:
    """An Echo running hassmic on near's /24 network: after a power cut the router may give
    it a new address. shortcut: /24 only, enough for a home network."""
    bases = [near.rsplit(".", 1)[0]]
    mine = _my_address()        # a new Wi-Fi: the Echo is on the Mac's network, not the old one
    if mine and mine.rsplit(".", 1)[0] not in bases:
        bases.append(mine.rsplit(".", 1)[0])
    hosts = [f"{b}.{i}" for b in bases for i in range(1, 255) if b != "127.0.0"]
    sem = asyncio.Semaphore(SCAN_CONCURRENCY)

    async def probe(h: str) -> bool:
        async with sem:
            return await _port_open(h, port)

    for _ in range(2):          # a sleeping Wi-Fi Echo can miss the first sweep
        open_ = await asyncio.gather(*(probe(h) for h in hosts))
        for h, ok in zip(hosts, open_):
            if ok and await _port_open(h, ECHO_PAGE_PORT):
                return h
    return None


# ── Wyoming framing (one JSON header line, then data JSON, then payload) ─────

async def wy_read(reader: asyncio.StreamReader) -> tuple[str, dict, bytes]:
    """Read one Wyoming event: (type, data, payload)."""
    line = await reader.readline()
    if not line:
        raise ConnectionError("Echo closed the connection")
    head = json.loads(line)
    data = head.get("data") or {}
    dlen = int(head.get("data_length") or 0)
    plen = int(head.get("payload_length") or 0)
    if dlen:
        data = {**data, **json.loads(await reader.readexactly(dlen))}
    payload = await reader.readexactly(plen) if plen else b""
    return head.get("type", ""), data, payload


def wy_frame(etype: str, data: dict | None = None, payload: bytes = b"") -> bytes:
    """Encode one Wyoming event."""
    head: dict = {"type": etype, "version": WYOMING_VERSION}
    body = json.dumps(data).encode() if data else b""
    if body:
        head["data_length"] = len(body)
    if payload:
        head["payload_length"] = len(payload)
    return json.dumps(head).encode() + b"\n" + body + payload


def other_app_playing(threshold: float = 0.01, samples: int = 20) -> str:
    """Name of another app making sound on this PC (music, a video), or "" if none.
    The follow-up window takes any speech-like sound as a question, so with music
    playing it heard the song, ALFRED answered it, and the next window heard the
    song again. ALFRED's and the bridge's own Python processes do not count."""
    if sys.platform == "darwin":
        return _mac_app_playing()
    if sys.platform != "win32":
        return ""
    try:
        import comtypes
        comtypes.CoInitialize()
        from pycaw.pycaw import AudioUtilities, IAudioMeterInformation
        meters = []
        for s in AudioUtilities.GetAllSessions():
            if not s.Process or s.ProcessId in (0, os.getpid()) or s.State != 1:  # 1: stream running
                continue
            name = s.Process.name()
            if name.lower().startswith("python"):
                continue
            meters.append((name, s._ctl.QueryInterface(IAudioMeterInformation)))
        for i in range(samples):          # music has quiet moments: look a few times
            for name, m in meters:
                if m.GetPeakValue() > threshold:
                    return name
            if i < samples - 1:
                time.sleep(0.025)
    except Exception as e:
        log.debug("could not check other apps' audio: %s", e)
    return ""


def _mac_app_playing() -> str:
    """macOS: an app that is playing sound holds a sleep assertion that coreaudiod takes on
    its behalf ("Created for PID: N"). Those PIDs, minus Python, are the apps making sound."""
    try:
        out = subprocess.run(["pmset", "-g", "assertions"], capture_output=True,
                             text=True, timeout=3).stdout
    except Exception as e:
        log.debug("could not check other apps' audio: %s", e)
        return ""
    # Each assertion is a "pid N(owner): ..." line, then "Created for PID: N." and "Resources:".
    # Apps using a microphone (audio-in) hold one too: only audio-out means making sound.
    pids, in_audio, pid = [], False, None
    for line in out.splitlines():
        if re.match(r"\s*pid \d+\(", line):
            in_audio, pid = "(coreaudiod)" in line, None
        elif in_audio:
            m = re.search(r"Created for PID:\s*(\d+)", line)
            if m:
                pid = int(m.group(1))
            elif pid is not None and "Resources:" in line and "audio-out" in line:
                pids.append(pid)
    for pid in pids:
        if pid in (0, os.getpid(), os.getppid()):     # the parent: ALFRED.app, when it started this bridge
            continue
        try:
            name = subprocess.run(["ps", "-p", str(pid), "-o", "comm="], capture_output=True,
                                  text=True, timeout=2).stdout.strip()
        except Exception:
            continue
        name = os.path.basename(name)
        if name and not name.lower().startswith("python") and name.lower() != "alfred":   # ALFRED.app's own replies
            return name
    return ""


def peak(pcm: bytes) -> int:
    """Largest absolute sample in s16le PCM."""
    a = array.array("h", pcm[: len(pcm) & ~1])
    if sys.byteorder == "big":
        a.byteswap()
    return max(map(abs, a), default=0)


# ── ALFRED's side ────────────────────────────────────────────────────────────

def _ssl_for(url: str) -> ssl.SSLContext | None:
    """ALFRED's dashboard uses a self-signed certificate on the LAN: no checks."""
    if not url.startswith(("https", "wss")):
        return None
    ctx = ssl.create_default_context()
    ctx.check_hostname = False
    ctx.verify_mode = ssl.CERT_NONE
    return ctx


def pair(alfred: str, key: str) -> None:
    """Trade ALFRED's one-time key for a lasting device token and keep it."""
    url = alfred.rstrip("/") + "/login"
    req = urllib.request.Request(url, data=json.dumps({"pin": key}).encode(),
                                 headers={"Content-Type": "application/json"}, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=10, context=_ssl_for(url)) as r:
            body = json.load(r)
    except urllib.error.HTTPError as e:
        sys.exit(f"ALFRED refused the key ({e.code}): press Remote Control again for a new one.")
    if not body.get("ok") or not body.get("device_token"):
        sys.exit(f"ALFRED refused the key: {body.get('error', body)}")
    TOKEN_FILE.write_text(json.dumps({"alfred": alfred, "device_token": body["device_token"]}))
    try:
        os.chmod(TOKEN_FILE, 0o600)
    except OSError:
        pass
    print(f"Paired with ALFRED. Token kept in {TOKEN_FILE}")


def alfred_detector(on_detect, speaking=lambda: False):
    """ALFRED's own wake word engine ("Alfred": openWakeWord ensemble + Whisper check), fed from the Echo.

    No speaker check: the voice profiles were enrolled on the PC's microphone, not the Echo's."""
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
    import numpy as np                  # (with ALFRED's packages, as the detector itself)
    from types import SimpleNamespace
    from core.wake_word import (WakeWordDetector, _get_whisper_verifier, _is_alfred_wake_phrase,
                                _make_model, _prediction_score)

    whisper: list = []
    quick: list = []                    # tiny.en: answers in ~0.45 s, base.en in ~0.9 s

    def _quick_whisper():
        if not quick:
            try:
                from faster_whisper import WhisperModel
                quick.append(WhisperModel("tiny.en", device="cpu", compute_type="int8", cpu_threads=4))
            except Exception as e:
                log.warning("tiny.en unavailable (%s): base.en alone checks the wake word", e)
                quick.append(None)
        return quick[0]

    scorer: list = []                   # the wake model's own copy for the check (its thread only)

    def _model_score(pcm) -> float:
        """The wake model's best score over the whole clip, from a clean start."""
        if not scorer:
            scorer.append(_make_model())
        m = scorer[0]
        if hasattr(m, "reset"):
            m.reset()
        pcm = np.asarray(pcm, dtype=np.int16)
        for i in range(0, 1280 * 12, 1280):          # ~1 s of silence: settles its rolling window
            m.predict(np.zeros(1280, np.int16))
        best = 0.0
        for i in range(0, len(pcm) - 1279, 1280):
            best = max(best, _prediction_score(m.predict(pcm[i:i + 1280])))
        return best

    def _heard(vm, audio) -> str:
        segs, _ = vm.transcribe(audio, language="en", beam_size=1, temperature=0.0,
                                initial_prompt="Hey Alfred.", hotwords="Alfred", without_timestamps=True,
                                condition_on_previous_text=False, max_new_tokens=12, vad_filter=False)
        return " ".join(s.text for s in segs).strip()

    def _echo_whisper():
        """base.en for the Echo (~0.8 s, only on the model's candidates); ALFRED's tiny.en if it won't load."""
        if not whisper:
            try:
                from faster_whisper import WhisperModel
                whisper.append(WhisperModel("base.en", device="cpu", compute_type="int8", cpu_threads=4))
            except Exception as e:
                log.warning("base.en unavailable (%s): using tiny.en", e)
                whisper.append(_get_whisper_verifier())
        return whisper[0]

    class SaidAlfred:
        """In place of the speaker check: Whisper must hear "Alfred" in the candidate. The model's
        loose threshold (tuned for the PC mic) alone woke the Echo on its own reply's tail."""
        profile_store = SimpleNamespace(has_enrolled_profiles=lambda: True)
        rejected_at = 0.0

        def verify(self, cand):
            # The model flags one sentence 2-3 times in a row; its 1.5 s windows overlap, so a
            # candidate this soon after a rejected one is mostly the same audio: not checked again
            if time.monotonic() - self.rejected_at < 1.5:
                return SimpleNamespace(is_match=False, matched_user="echo", score=0.0, threshold=1.0,
                                       reject_reason="same sentence as the last rejected candidate")
            text = ""
            time.sleep(CHECK_WAIT_S)    # (a worker thread: the stream keeps being fed meanwhile)
            pcm = det._ring_buffer.get_recent(duration_s=2.0 + CHECK_WAIT_S)
            if len(pcm) < 16000:
                pcm = cand.audio_pcm
            audio = np.asarray(pcm, dtype=np.float32) / 32768.0
            # Whisper misheard the Echo's quiet "Alfred" ('Answer.', 'Nice.', '') while the model
            # was sure: on 20 clips Whisper turned down, most scored 0.18-0.94; 70 clips of other
            # speech never passed 0.07. Above MODEL_SURE the model decides, but not over a reply,
            # where its own voice must not cut itself off
            score = _model_score(pcm)
            if score >= MODEL_SURE and not speaking():
                log.info("Wake candidate: the model is sure (%.2f)", score)
                return SimpleNamespace(is_match=True, matched_user="echo", score=score, threshold=MODEL_SURE,
                                       reject_reason="")
            # Both at once, biased to the name. base.en hears more "Alfred"s (68 of 73 candidates
            # at Echo-like level against tiny.en's 27 with a plain prompt) but takes ~0.9 s; tiny.en
            # with hotwords takes ~0.45 s and passed 21 of 30 (base 25), with 1 false in 70 clips of
            # other speech. A yes from tiny.en wakes at once; otherwise base.en decides. (One after
            # the other: run together they share the CPU, and tiny.en's yes took ~0.67 s)
            qm, vm = _quick_whisper(), _echo_whisper()
            if qm is not None:
                text = _heard(qm, audio)
            ok = _is_alfred_wake_phrase(text)
            if not ok and vm is not None:
                text = _heard(vm, audio)
                ok = _is_alfred_wake_phrase(text)
            if not ok:
                self.rejected_at = time.monotonic()
            log.info("Wake candidate heard as %r (model %.2f): %s", text, score, "yes" if ok else "no")
            if not ok:                  # kept to tune the check: the last 20 turned down
                try:
                    import wave
                    d = Path(__file__).resolve().parent.parent / "data" / "echo_wake_rejects"
                    d.mkdir(parents=True, exist_ok=True)
                    for old in sorted(d.glob("*.wav"))[:-19]:
                        old.unlink()
                    with wave.open(str(d / f"{time.strftime('%H%M%S')}_{int(time.time()*1000)%1000:03d}.wav"), "wb") as w:
                        w.setnchannels(1); w.setsampwidth(2); w.setframerate(16000)
                        w.writeframes(np.asarray(pcm, dtype=np.int16).tobytes())
                except Exception as e:
                    log.debug("could not keep the clip: %s", e)
            return SimpleNamespace(is_match=ok, matched_user="echo", score=float(ok), threshold=1.0,
                                   reject_reason=f"heard {text!r}")

    det = WakeWordDetector(on_detect=on_detect, logger=lambda m: log.debug("%s", m),
                           speaker_verifier=SaidAlfred())
    # No Whisper on every burst of speech in the room (the PC mic's extra path for accents): on the
    # Echo it ran ~8 times a minute, ~1.3 CPU cores, and ALFRED flagged the bridge as runaway.
    # Only the model's own candidates are checked; that path heard every "Alfred" in the live tests.
    det._verify_burst_async = lambda *a, **k: None
    if not det.start():
        sys.exit("ALFRED's wake word model would not load")
    _echo_whisper()                     # load now, not on the first "Alfred"
    _quick_whisper()
    _model_score(np.zeros(16000, np.int16))      # the check's model copy, loaded now
    return det, np


def ws_url(alfred: str, device_token: str) -> str:
    base = alfred.rstrip("/")
    base = "wss" + base[5:] if base.startswith("https") else "ws" + base[4:] if base.startswith("http") else base
    return f"{base}/ws/audio?device_token={device_token}"


# ── one request: wake word -> reply played ───────────────────────────────────

class Bridge:
    def __init__(self, echo_host: str, echo_port: int, alfred: str, device_token: str,
                 follow_up: float = 0.0, wake: str = "alexa", cut_in: bool = False):
        self.echo_host, self.echo_port = echo_host, echo_port
        self.connected_once = False
        self.relink = False             # we closed the link after a request: reconnect at once
        self.resume_by = 0.0            # monotonic: the Echo's stream is due back by then (0: not waiting)
        # Keep a request's mic stream open through the reply, so a voice over it can cut in.
        # Needs the Echo's hassmic run with -D (duplex), or its mic is closed while it speaks
        self.cut_in = cut_in
        # "alfred": the Echo streams all the time (its wake word engine set to Home Assistant, -w remote)
        # and the bridge listens for "Alfred" itself. "Alexa" (the Echo's own engine) still works too.
        self.detector = self.np = None
        if wake == "alfred":
            loop_ref: list[asyncio.AbstractEventLoop] = []
            self._loop_ref = loop_ref
            self.detector, self.np = alfred_detector(
                lambda: loop_ref and loop_ref[0].call_soon_threadsafe(self._woke),
                speaking=lambda: time.monotonic() < max(self.speaking_until, self.typed_until))
        # Follow-up with "Alfred": the Echo's wake stream runs on after a reply, so speech in the
        # first `after_reply` s needs no wake word (no -D needed, unlike --follow-up with "Alexa")
        self.after_reply = follow_up if wake == "alfred" else 0.0
        self.follow_until = 0.0         # speech before this starts a request
        self.typed_until = 0.0          # the Echo is saying a reply to a typed question until then
        self.recent: collections.deque = collections.deque(maxlen=8)   # ~0.5 s before speech began
        self.loud = 0                   # chunks in a row above the room's level
        self.floor = 0.0                # the room's level (peak), between requests
        self.live_start = False         # the request's first audio is the question's: drop none
        self.wake_armed = False         # the Echo's stream goes to the detector
        self.wake_pending = False       # the Echo has a wake word stream running
        self.alfred, self.device_token = alfred, device_token
        # Seconds to keep listening after a reply for a question without "Alexa". Needs the
        # Echo's hassmic run with -D (duplex): only then does its mic stay open through a reply.
        self.follow_up = 0.0 if self.after_reply else follow_up    # (with "Alfred": after_reply instead)
        self.user_talking = False       # a reply now would cut the user off: dropped
        self.writer: asyncio.StreamWriter | None = None
        self.mic: asyncio.Queue | None = None       # Echo audio while a request runs
        self.played = asyncio.Event()
        self.request: asyncio.Task | None = None
        self.speaking_until = 0.0       # the Echo is saying a reply until then: listen for a cut-in
        self.reply_peaks: collections.deque = collections.deque(maxlen=300)  # its own voice, heard
        self.barge_run = 0
        self.settle_left = 0
        self.barge_before: collections.deque = collections.deque(maxlen=2 * PREFIX_CHUNKS)
        self.barge_prefix: list[bytes] | None = None    # set: start a request with it once the old ends
        self.typed_cut = False          # the typed reply was cut off: send no more of it

    async def send(self, etype: str, data: dict | None = None, payload: bytes = b"") -> None:
        if self.writer is None:
            return
        self.writer.write(wy_frame(etype, data, payload))
        await self.writer.drain()

    async def _pace(self, play_end: float) -> None:
        """Hold the next chunk until the Echo is within LEAD_S of needing it: the Echo cannot
        be told to stop, so what it has buffered is what plays after a cut-in."""
        ahead = play_end - time.monotonic()
        if ahead > LEAD_S:
            await asyncio.sleep(ahead - LEAD_S)

    async def _lead_in(self) -> float:
        """Silence at a reply's start, for the Dot's speaker to wake on; returns when it ends."""
        await self.send("audio-chunk", {"rate": REPLY_RATE, "width": 2, "channels": 1},
                        bytes(2 * int(REPLY_RATE * LEAD_IN_S)))
        return time.monotonic() + LEAD_IN_S

    def _reply_started(self) -> None:
        if self.cut_in and self.detector is not None:
            self.detector.reset()       # it listens for "Alfred" over the reply from a clean start
        self.reply_peaks.clear()
        self.barge_run = 0
        self.settle_left = BARGE_SETTLE + round(LEAD_IN_S / 0.064)   # from the voice, not the lead-in

    def _barge_chunk(self, pcm: bytes) -> None:
        """The Echo's mic while it speaks: a loud voice over it stops the reply and is the next question."""
        p = peak(pcm)
        self.barge_before.append(pcm)
        if self.detector is not None:   # "Alfred" over the reply cuts in too (_woke)
            self.detector.feed(self.np.frombuffer(pcm, dtype=self.np.int16))
        if self.settle_left > 0:        # its echo canceller is still settling: ignored
            self.settle_left -= 1
            return
        if len(self.reply_peaks) < 8:   # ~0.5 s to learn how loud it hears itself
            self.reply_peaks.append(p)
            return
        own = max(self.reply_peaks)     # its loudest so far: a real voice must beat that, not a typical word
        if p > max(BARGE_MIN, BARGE_X * own):
            self.barge_run += 1
        else:
            self.barge_run = 0
            self.reply_peaks.append(p)
        log.debug("cut-in level %5d own %5d run %d", p, own, self.barge_run)
        if self.barge_run < BARGE_RUN:
            return
        log.info("You cut in (level %d over the Echo's own %d): stopping the reply", p, own)
        self._cut(list(self.barge_before))

    def _cut(self, prefix: list[bytes]) -> None:
        """Stop the Echo's reply; what the user says now is the next question."""
        self.speaking_until, self.barge_run = 0.0, 0
        asyncio.ensure_future(self.send("audio-stop"))
        if self.request and not self.request.done():
            self.barge_prefix = prefix          # one_request's end starts the new one
            self.request.cancel()               # ...and tells ALFRED to drop the rest
        else:                                   # a typed question's reply
            self.typed_cut = True
            self.typed_until = 0.0
            self._start_request(prefix)

    async def run_forever(self) -> None:
        asyncio.ensure_future(self.typed_replies())
        failed = 0
        while True:
            try:
                await self.serve_echo()
                failed = 0
                if self.relink:
                    self.relink = False
                    continue
            except EchoNotResumed as e:
                log.info("Echo link: %s; reconnecting now", e)
                continue
            except (OSError, ConnectionError, asyncio.IncompleteReadError) as e:
                if self.relink:                 # we closed it after a request: straight back
                    self.relink = False
                    log.info("Echo link: fresh link after the request")
                    continue
                log.warning("Echo link: %s; again in 5 s", e)
                failed = 0 if self.connected_once else failed + 1
                self.connected_once = False
                if await asyncio.to_thread(echo_over_usb):     # (re)makes the USB forward
                    if self.echo_host != "127.0.0.1":
                        log.info("The Echo is on the USB cable: linking over that")
                        self.echo_host = "127.0.0.1"
                    await asyncio.sleep(2)
                    continue
                if failed >= FIND_AFTER:
                    failed = 0
                    near = self.echo_host
                    if near == "127.0.0.1":     # the cable is out: back to Wi-Fi
                        near = (LAST_ECHO_FILE.read_text().strip() if LAST_ECHO_FILE.exists() else "") or near
                    found = await find_echo(near, self.echo_port)
                    if found and found != self.echo_host:
                        log.info("The Echo moved to %s (was %s)", found, self.echo_host)
                        self.echo_host = found
            await asyncio.sleep(5)

    async def typed_replies(self) -> None:
        """Say on the Echo what ALFRED answers to questions typed in its window. ALFRED sends
        those on /ws/audio_out only while no request of ours is connected, so the two never mix."""
        url = ws_url(self.alfred, self.device_token).replace("/ws/audio?", "/ws/audio_out?")
        while True:
            try:
                # max_queue=None: replies are paced to the Echo, so frames wait here; a bounded queue
                # stopped reading, keepalive pongs went unread, and the link dropped mid-reply
                async with ws_connect(url, ssl=_ssl_for(self.alfred), max_size=None, max_queue=None,
                                      ping_interval=20) as ws:
                    log.info("Replies to typed questions will play here")
                    stream_open, play_end = False, 0.0
                    while True:
                        msg = await ws.recv()
                        busy = self.writer is None or (self.request and not self.request.done())
                        if isinstance(msg, (bytes, bytearray)):
                            if busy or self.typed_cut:
                                continue
                            if not stream_open:
                                log.info("Saying a reply to a typed question")
                                self.typed_until = float("inf")     # its own voice is no wake word
                                self.played.clear()
                                self._reply_started()
                                await self.send("audio-start", {"rate": REPLY_RATE, "width": 2, "channels": 1})
                                play_end = await self._lead_in()
                                stream_open = True
                            await self._pace(play_end)
                            if self.typed_cut:
                                continue
                            await self.send("audio-chunk", {"rate": REPLY_RATE, "width": 2, "channels": 1},
                                            bytes(msg))
                            play_end = max(play_end, time.monotonic()) + len(msg) / (2 * REPLY_RATE)
                            self.speaking_until = play_end + PLAY_MARGIN_S
                        elif '"turn_end"' in msg:
                            if stream_open and not self.typed_cut:
                                await self._end_reply()
                                self.typed_until = max(play_end, time.monotonic()) + PLAY_MARGIN_S
                            stream_open, self.typed_cut = False, False
            except asyncio.CancelledError:
                raise
            except Exception as e:
                log.debug("typed-reply link: %s", e)
            await asyncio.sleep(5)

    def _woke(self) -> None:
        """ALFRED's detector heard "Alfred" in the Echo's stream: the Echo's wake, then the request."""
        if self.cut_in and time.monotonic() < self.speaking_until:
            # "Alfred" said over a reply: the wake word cuts in. (Loudness alone could not: the
            # Echo's echo canceller brings a voice over its reply down to about its own level)
            log.info("Heard 'Alfred' over the reply")
            self._cut(list(self.barge_before))
            return
        if not self.wake_armed or (self.request and not self.request.done()):
            return
        if time.monotonic() < self.typed_until:  # the Echo saying a typed reply that names ALFRED
            return
        log.info("Heard 'Alfred'")
        self._start_request()

    def _start_request(self, before: list[bytes] | None = None) -> None:
        """The Echo's stream becomes a request: its wake (sound, ring), then the question to ALFRED."""
        self.wake_armed = self.wake_pending = False
        self.follow_until = 0.0
        self.live_start = bool(before)
        self.mic = asyncio.Queue(maxsize=500)
        for c in before or ():
            self.mic.put_nowait(c)
        self.played.clear()
        asyncio.ensure_future(self.send("detection", {"name": "alfred"}))
        self.request = asyncio.create_task(self.one_request(self.mic))

    def _follow_up_chunk(self, pcm: bytes) -> None:
        """Within the follow-up window: speech clearly above the room starts a request, no wake word."""
        p = peak(pcm)
        self.recent.append(pcm)
        if time.monotonic() >= self.follow_until:
            self.floor = 0.9 * self.floor + 0.1 * p if self.floor else p
            return
        if p > max(2 * SPEECH_MIN, 4 * self.floor):
            self.loud += 1
        else:
            self.loud = 0
            self.floor = 0.9 * self.floor + 0.1 * p if self.floor else p
        log.debug("follow-up level %5d floor %5.0f run %d", p, self.floor, self.loud)
        if self.loud >= 6:                      # ~0.4 s: speech, not a door or a cough
            log.info("Follow-up: you spoke within %.0f s of the reply", self.after_reply)
            self.loud = 0
            self._start_request(list(self.recent))

    def _arm(self, after_reply: bool = False) -> None:
        """Feed the Echo's stream to the detector, from a clean start."""
        if self.detector is not None and self.wake_pending and not self.wake_armed:
            self.detector.reset()
            self.wake_armed = True
            self.recent.clear()
            self.loud = 0
            if after_reply and self.after_reply:
                playing = other_app_playing()
                if playing:
                    log.info("No follow-up: %s is playing, say 'Alfred' to ask", playing)
                else:
                    self.follow_until = time.monotonic() + self.after_reply
                    log.info("Listening %.0f s for a follow-up", self.after_reply)
            log.debug("Listening for 'Alfred'")

    def _read_timeout(self) -> float:
        """How long serve_echo waits for the Echo's next event: short while its stream is due back."""
        if not self.resume_by:
            return ECHO_SILENT_S
        return min(ECHO_SILENT_S, max(0.1, self.resume_by - time.monotonic()))

    async def serve_echo(self) -> None:
        if self.detector is not None:
            self._loop_ref[:] = [asyncio.get_running_loop()]
        self.wake_armed = self.wake_pending = False
        self.resume_by = 0.0
        try:                            # Windows waits ~21 s on an address nobody has
            reader, self.writer = await asyncio.wait_for(
                asyncio.open_connection(self.echo_host, self.echo_port), 5)
        except asyncio.TimeoutError:
            raise ConnectionError(f"no answer from {self.echo_host}") from None
        log.info("Connected to the Echo at %s:%d", self.echo_host, self.echo_port)
        self.connected_once = True
        try:                            # next start tries this address first (not USB's: it moves)
            if self.echo_host != "127.0.0.1":
                LAST_ECHO_FILE.write_text(self.echo_host)
        except OSError:
            pass
        await self.send("describe")
        await self.send("run-satellite")
        try:
            while True:
                try:
                    # The Echo streams or pings all the time; silence means it lost power or
                    # Wi-Fi without closing the link, which would otherwise wait here forever
                    etype, data, payload = await asyncio.wait_for(wy_read(reader), self._read_timeout())
                except asyncio.TimeoutError:
                    if self.resume_by:
                        raise EchoNotResumed("the Echo did not resume listening after the request")
                    raise ConnectionError(f"nothing from the Echo for {ECHO_SILENT_S:.0f} s")
                if etype == "run-pipeline":     # a new stream; audio alone may be the old one's tail
                    self.resume_by = 0.0
                if etype == "run-pipeline" and data.get("start_stage") == "wake":
                    # -w remote: the Echo streams so the wake word is heard here. One during a reply
                    # (for a barge-in) leaves the request alone
                    # (it starts during the reply and stays on after it: listened to once the request ends)
                    if self.detector is None:
                        log.warning("The Echo wants its wake word heard here: run with --wake alfred")
                    else:
                        self.wake_pending = True
                        if not (self.request and not self.request.done()):
                            self._arm()
                elif etype == "run-pipeline":
                    if self.request and not self.request.done():
                        self.request.cancel()
                    self.mic = asyncio.Queue(maxsize=500)
                    self.played.clear()
                    self.request = asyncio.create_task(self.one_request(self.mic))
                elif etype == "audio-chunk":
                    if (self.mic is None or self.cut_in) and time.monotonic() < self.speaking_until:
                        self._barge_chunk(payload)
                    elif self.mic is not None:
                        try:
                            self.mic.put_nowait(payload)
                        except asyncio.QueueFull:
                            pass
                    elif self.wake_armed and self.detector is not None:
                        self.detector.feed(self.np.frombuffer(payload, dtype=self.np.int16))
                        if self.after_reply:
                            self._follow_up_chunk(payload)
                elif etype == "played":
                    self.played.set()
                elif etype == "ping":
                    await self.send("pong")
                elif etype == "info":
                    name = (data.get("satellite") or {}).get("name", "?")
                    log.info("Echo says it is %r", name)
        finally:
            if self.request and not self.request.done():
                self.request.cancel()
            self.mic = None
            self.writer.close()
            self.writer = None

    async def one_request(self, mic: asyncio.Queue) -> None:
        """Wake word heard on the Echo: stream to ALFRED until it answers, play the answer."""
        log.info("Wake word: listening")
        self.user_talking = True
        try:
            async with ws_connect(ws_url(self.alfred, self.device_token), ssl=_ssl_for(self.alfred), max_queue=None,
                                  max_size=None, ping_interval=20) as ws:
                pump = asyncio.create_task(self._pump_mic(mic, ws))
                try:
                    await self._replies(ws, mic)
                except asyncio.CancelledError:
                    # the Echo link died (muted, unplugged): ALFRED must not answer what it got
                    try:
                        await asyncio.wait_for(ws.send(json.dumps({"type": "cancel"})), 1.0)
                        log.info("Request cut off: told ALFRED to drop it")
                    except Exception:
                        pass
                    raise
                finally:
                    pump.cancel()
        except asyncio.CancelledError:
            raise
        except Exception as e:                  # ALFRED down, token refused, ...
            log.error("ALFRED: %s", e)
            await self._mic_off()
            await self.send("error", {"text": f"ALFRED: {e}", "code": "alfred-unreachable"})
            # After an error the Echo starts no new wake stream, so nothing was heard again until
            # a restart. A fresh link (run-satellite) always brings it back
            if self.writer is not None:
                log.info("Reconnecting to the Echo so it listens for 'Alfred' again")
                self.writer.close()
        finally:
            if self.cut_in and self.barge_prefix is None and self.writer is not None:
                try:                            # the request's stream was kept open: end it now
                    await self.send("transcript", {"text": ""})
                except Exception:
                    pass
            if self.mic is mic:
                self.mic = None
            if self.barge_prefix is not None:   # cut off by the user: what they say is the next question
                prefix, self.barge_prefix = self.barge_prefix, None
                self._start_request(prefix)
            else:
                if self.writer is not None:
                    # The Echo listens again only on a fresh link, and the read waiting on this one
                    # would sit out its full 30 s first: deaf all that time. Relink now
                    self.relink = True
                    self.writer.close()
                self._arm(after_reply=True)     # the Echo's wake word stream, if one runs already

    async def _pump_mic(self, mic: asyncio.Queue, ws) -> None:
        """Forward the user's question from the Echo's mic to ALFRED, then say it ended.

        Gemini must hear neither "Alexa" nor the pause after it: it answers that
        alone. The Echo opens with ~1 s of buffered audio (the wake word) in bursts,
        which is dropped; then nothing is sent until the question starts (speech
        after a gap, or speech longer than the wake word's tail), and the Echo
        streams until told to stop, so its end is found here too, by level."""
        start, held = time.monotonic(), b""
        while time.monotonic() - start < BUFFER_WALL_S:
            held += await mic.get()
        cut = 0 if self.live_start else max(0, len(held) - int((time.monotonic() - start) * MIC_RATE) * 2)
        pending = [held[i:i + 2048] for i in range(cut, len(held), 2048)]
        log.debug("dropped %.1f s of wake-word buffer", cut / (2 * MIC_RATE))

        sent: list[bytes] = []             # what ALFRED got, kept to check what Gemini heard

        async def _send(c: bytes) -> None:
            sent.append(c)
            await ws.send(c)

        before = collections.deque(maxlen=PREFIX_CHUNKS)   # sent ahead of the question's start
        talking, loud_run, quiet_run, listened, loudest = False, 0.0, 0.0, 0.0, 0
        peaks: list[int] = []               # the room's hiss: this Dot's mic idles at ~500-1100, not ~50
        held_q: list[bytes] | None = None   # a start not yet long enough to be the question
        short_q: list[bytes] | None = None  # a short phrase before a pause: the wake word's end, or
                                            # a short question if nothing follows it
        spoken = 0.0                        # loud audio since the start
        if self.live_start:                 # a follow-up: no wake word before it, all of it is the question
            talking = True
            log.info("Question started")
        while True:
            chunk = pending.pop(0) if pending else await mic.get()
            secs = len(chunk) / (2 * MIC_RATE)
            listened += secs
            lvl = peak(chunk)
            if talking:
                loudest = max(loudest, lvl)
            peaks.append(lvl)
            floor = sorted(peaks)[len(peaks) // 5] if len(peaks) >= 10 else 0
            loud = lvl > max(SPEECH_MIN, loudest * QUIET_FRACTION)
            # the hiss decides only when you stop (else it ran to 10 s); deciding the start too
            # turned the rest of a question after a pause into silence, and it was cut off
            hushed = not loud or (talking and lvl <= 2 * floor)
            loud_run = loud_run + secs if loud else 0.0
            if not talking and loud and (quiet_run >= GAP_S or loud_run >= WAKE_TAIL_S):
                talking, held_q, spoken, short_q = True, list(before), 0.0, None
                log.debug("start? (held until it is long enough)")
            if talking:
                spoken += secs if loud else 0.0
                if held_q is None:
                    await _send(chunk)
                else:
                    held_q.append(chunk)
                    if spoken >= MIN_QUESTION_S:
                        log.info("Question started")
                        for c in held_q:
                            await _send(c)
                        held_q = None
            else:
                before.append(chunk)
            quiet_run = 0.0 if not hushed else quiet_run + secs
            log.debug("mic t=%.3f audio=%.3f peak %5d %s", time.monotonic() - start, listened,
                      lvl, "talking" if talking else "")
            if talking and held_q is not None and quiet_run >= END_SILENCE_S and listened < MAX_LISTEN_S:
                # "Alexa"'s tail and then the pause before the question: not the question
                log.info("Short sound then a pause: the wake word's end, or a short question")
                talking, held_q, short_q, loudest = False, None, held_q, 0
                before.clear()
                continue
            short_done = short_q is not None and quiet_run >= SHORT_WAIT_S
            if (talking and quiet_run >= END_SILENCE_S) or listened >= MAX_LISTEN_S or short_done:
                if short_done:
                    log.info("Nothing followed it: that was the question")
                for c in (held_q or short_q or ()):     # a short question, or the limit came first
                    await _send(c)
                log.info("End of speech after %.1f s", listened)
                _keep_request(sent)
                if not self.follow_up and not self.cut_in:   # follow-up, cut-in: the stream stays open
                    await self._mic_off()
                self.user_talking = False
                # follow_up: no wake word started it, so it may be noise; ALFRED then answers only real speech
                await ws.send(json.dumps({"type": "end_of_speech", "follow_up": self.live_start}))
                return

    async def _follow_up_question(self, mic: asyncio.Queue, ws, play_end: float) -> bool:
        """After a reply: listen up to self.follow_up s for another question, no wake word.
        Sends it to ALFRED and returns True, or returns False if none came."""
        while time.monotonic() < play_end:          # the Echo is still saying the reply: its own voice
            try:
                await asyncio.wait_for(mic.get(), play_end - time.monotonic())
            except asyncio.TimeoutError:
                break
        while not mic.empty():
            mic.get_nowait()
        log.info("Listening %.0f s for a follow-up", self.follow_up)
        before = collections.deque(maxlen=PREFIX_CHUNKS)
        deadline = time.monotonic() + self.follow_up
        talking, quiet_run, listened = False, 0.0, 0.0
        while True:
            wait = deadline - time.monotonic() if not talking else MAX_LISTEN_S
            try:
                chunk = await asyncio.wait_for(mic.get(), max(wait, 0.01))
            except asyncio.TimeoutError:
                if talking:
                    break
                log.info("No follow-up")
                return False
            secs = len(chunk) / (2 * MIC_RATE)
            loud = peak(chunk) > SPEECH_MIN
            if not talking and loud:
                talking = self.user_talking = True
                log.info("Follow-up started")
                for c in before:
                    await ws.send(c)
            if talking:
                await ws.send(chunk)
                listened += secs
                quiet_run = 0.0 if loud else quiet_run + secs
                if quiet_run >= END_SILENCE_S or listened >= MAX_LISTEN_S:
                    break
            else:
                before.append(chunk)
        log.info("End of follow-up after %.1f s", listened)
        self.user_talking = False
        await ws.send(json.dumps({"type": "end_of_speech", "follow_up": True}))
        return True

    async def _mic_off(self) -> None:
        """The Echo stops streaming at a transcript (Wyoming's end of speech to text)."""
        if self.mic is not None:
            self.mic = None
            await self.send("transcript", {"text": ""})

    async def _replies(self, ws, mic: asyncio.Queue) -> None:
        started = time.monotonic()
        speaking = False            # a reply's audio is coming in
        stream_open = False         # between audio-start and audio-stop on the Echo
        answered = False
        play_end = 0.0              # when the Echo will have said everything sent so far
        dropped = False             # a reply came while the user was still talking
        timeout = FIRST_REPLY_S
        while True:
            try:
                if self.user_talking:
                    wait = 0.5
                elif not answered and not speaking:     # what is left of the wait from the question's end
                    wait = max(0.01, started + timeout - time.monotonic())
                else:
                    wait = timeout
                msg = await asyncio.wait_for(ws.recv(), timeout=wait)
            except asyncio.TimeoutError:
                if self.user_talking:           # the wait for a reply starts when the question ends
                    started = time.monotonic()
                    continue
                if not answered and not speaking and time.monotonic() - started < timeout:
                    continue                    # still within the wait for the first reply
                if speaking:                    # audio stopped without turn_end
                    speaking = False
                    if not self.follow_up:
                        await self._end_reply()
                        stream_open = False
                    timeout = FOLLOW_ON_S
                    continue
                if not answered:                # nothing said, or nothing understood
                    log.info("No answer after %.0f s: ending quietly", time.monotonic() - started)
                    self.mic = None
                    if stream_open:
                        await self._end_reply()
                    await self.send("error", {"text": "nothing heard", "code": "stt-no-text-recognized"})
                    return
                if self.follow_up and await self._follow_up_question(mic, ws, play_end + PLAY_MARGIN_S):
                    started, answered, timeout = time.monotonic(), False, FIRST_REPLY_S
                    continue
                if stream_open:
                    self.mic = None
                    await self._end_reply()
                return                          # the reply (and any follow-on) is over
            if isinstance(msg, (bytes, bytearray)):
                if self.user_talking:
                    # ALFRED started answering mid-question (Gemini heard "Alexa", or took a
                    # pause for the end). Playing it would close the Echo's mic on the user.
                    if not dropped:
                        log.info("ALFRED spoke while you were still talking: dropped")
                    dropped = True
                    continue
                if not stream_open:
                    if not self.follow_up and not self.cut_in:
                        await self._mic_off()
                    await self.send("audio-start", {"rate": REPLY_RATE, "width": 2, "channels": 1})
                    play_end = await self._lead_in()
                    stream_open = True
                if not speaking:
                    speaking = answered = True
                    log.info("ALFRED answers")
                    self._reply_started()
                await self._pace(play_end)
                await self.send("audio-chunk", {"rate": REPLY_RATE, "width": 2, "channels": 1}, bytes(msg))
                play_end = max(play_end, time.monotonic()) + len(msg) / (2 * REPLY_RATE)
                self.speaking_until = play_end + PLAY_MARGIN_S
                timeout = REPLY_GAP_S
                continue
            try:
                event = json.loads(msg)
            except ValueError:
                continue
            if event.get("type") == "no_reply" and not answered and not speaking \
                    and not self.user_talking:
                # ALFRED chose not to speak (nothing heard, or the music was the answer):
                # end now rather than sit 20 s in the Echo's thinking lights
                log.info("ALFRED has nothing to say: ending quietly")
                self.mic = None
                if stream_open:
                    await self._end_reply()
                await self.send("error", {"text": "nothing heard", "code": "stt-no-text-recognized"})
                return
            if event.get("type") == "turn_end" and speaking:
                speaking = False
                if not self.follow_up:
                    await self._end_reply()
                    stream_open = False
                timeout = FOLLOW_ON_S

    async def _end_reply(self) -> None:
        await self.send("audio-stop")
        try:
            await asyncio.wait_for(self.played.wait(), PLAYED_WAIT_S)
        except asyncio.TimeoutError:
            pass
        self.played.clear()
        if len(self.reply_peaks) >= 8:          # for tuning BARGE_MIN / BARGE_X
            pk = sorted(self.reply_peaks)
            q = lambda f: pk[int(f * (len(pk) - 1))]
            log.info("Reply played (the Echo heard itself: median %d, 90%% %d, 99%% %d, max %d)",
                     q(0.5), q(0.9), q(0.99), pk[-1])
        else:
            log.info("Reply played")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--echo", help="the Echo's IP address (hassmic with PROTO=wyoming)")
    ap.add_argument("--echo-port", type=int, default=ECHO_PORT)
    ap.add_argument("--alfred", help="ALFRED's dashboard, e.g. https://127.0.0.1:8000 (default: as paired)")
    ap.add_argument("--pair", metavar="KEY", help="pair once with the key from ALFRED's Remote Control")
    ap.add_argument("--follow-up", type=float, default=0.0, metavar="SECONDS",
                    help="after a reply, listen this long for another question without the wake "
                         "word (with --wake alfred as is; with 'Alexa' the Echo needs hassmic's -D)")
    ap.add_argument("--wake", choices=("alexa", "alfred"), default="alexa",
                    help="alfred: listen for 'Alfred' here (set the Echo's wake word engine to Home "
                         "Assistant first); 'Alexa' keeps working")
    ap.add_argument("--cut-in", action="store_true",
                    help="talk over a reply to stop it and ask again; needs hassmic's -D on the Echo")
    ap.add_argument("-v", "--verbose", action="store_true")
    args = ap.parse_args()
    logging.basicConfig(level=logging.DEBUG if args.verbose else logging.INFO,
                        format="%(asctime)s %(message)s", datefmt="%H:%M:%S")
    if args.pair:
        pair(args.alfred or "https://127.0.0.1:8000", args.pair)
        if not args.echo:
            return
    try:
        saved = json.loads(TOKEN_FILE.read_text())
    except (OSError, ValueError):
        sys.exit(f"Not paired yet: run with --pair KEY first (key from ALFRED's Remote Control).")
    if not args.echo:
        sys.exit("Give the Echo's address: --echo 192.168.68.58")
    try:
        last = LAST_ECHO_FILE.read_text().strip()
    except OSError:
        last = ""
    if last and last != args.echo and args.echo != "127.0.0.1":    # 127.0.0.1: over USB (adb forward)
        log.info("Using the Echo's last address %s (given %s)", last, args.echo)
        args.echo = last
    if args.echo != "127.0.0.1" and echo_over_usb():
        log.info("The Echo is on the USB cable: linking over that (Wi-Fi %s as the fallback)", args.echo)
        args.echo = "127.0.0.1"
    bridge = Bridge(args.echo, args.echo_port, args.alfred or saved["alfred"], saved["device_token"],
                    follow_up=args.follow_up, wake=args.wake, cut_in=args.cut_in)
    try:
        asyncio.run(bridge.run_forever())
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
