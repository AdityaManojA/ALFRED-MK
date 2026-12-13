"""Run: python tests/echo_bridge_selfcheck.py
Self-check for the bridge's question detection: fake ws + mic queue, synthetic PCM.
7777 marks the wake word (must never reach ALFRED), 5000 the question."""
import asyncio, json, math, struct, sys
sys.path.insert(0, str(__import__("pathlib").Path(__file__).resolve().parents[1] / "tools"))
import echo_bridge as eb

def tone(secs, amp):
    n = int(secs * eb.MIC_RATE)
    return struct.pack(f"<{n}h", *(int(amp * math.sin(i / 5)) for i in range(n)))

def split(pcm, n=2048): return [pcm[i:i + n] for i in range(0, len(pcm), n)]   # 64 ms, like the Echo

class WS:
    def __init__(self): self.sent = []
    async def send(self, m): self.sent.append(m)

async def run(burst, live, speed=1.0):
    """burst arrives at once (the Echo's buffer), live in real time (or faster)."""
    b = eb.Bridge("x", 1, "http://x", "t")
    async def nosend(*a, **k): pass
    b.send = nosend
    q = asyncio.Queue(); b.mic = q; ws = WS()
    for c in split(burst): q.put_nowait(c)
    async def feed():
        for c in split(live):
            q.put_nowait(c); await asyncio.sleep(0.064 / speed)
    f = asyncio.create_task(feed())
    await asyncio.wait_for(b._pump_mic(q, ws), 15); f.cancel()
    assert ws.sent[-1] == json.dumps({"type": "end_of_speech"})
    audio = b"".join(x for x in ws.sent if isinstance(x, bytes))
    a = len(audio) / 32000
    assert eb.peak(audio) < 7000, "wake word was forwarded"
    return a, audio

Q, END = tone(1.2, 5000), tone(2, 10)
# wake word in the buffer, a pause, the question: only ~0.3 s before + question + 0.8 s quiet
a, au = asyncio.run(run(tone(0.6, 7777) + tone(1.2, 10), tone(0.4, 10) + Q + END))
assert 2.1 < a < 2.5 and eb.peak(au) >= 4900, a
# the wake word's tail runs into the live audio, a pause, then the question
a, au = asyncio.run(run(tone(1.0, 10), tone(0.4, 7777) + tone(1.0, 10) + Q + END))
assert 2.1 < a < 2.5, a
# no buffer at all, tail is the very first chunk
a, au = asyncio.run(run(b"", tone(0.3, 7777) + tone(0.6, 10) + Q + END))
assert 2.1 < a < 2.5, a
# no pause after the wake word: the question starts once speech outlasts a tail
a, au = asyncio.run(run(tone(1.0, 10), tone(1.6, 5000) + END))
assert eb.peak(au) >= 4900 and 1.5 < a < 2.2, a
# nothing said after the wake word: nothing sent, stops at MAX_LISTEN_S
a, au = asyncio.run(run(tone(1.0, 10), tone(14, 10), speed=4))
assert a == 0, a
assert eb.peak(struct.pack("<3h", 5, -300, 7)) == 300
# "Alexa" ends after the buffer, then the user waits 1.5 s before asking: the tail is not the question
a, au = asyncio.run(run(tone(1.0, 10), tone(0.2, 10) + tone(0.3, 7777) + tone(1.5, 10) + Q + END))
assert 2.1 < a < 2.5 and eb.peak(au) >= 4900, a
# a short command after the wake word ("go to sleep") with nothing after it: still sent
a, au = asyncio.run(run(tone(1.0, 10), tone(0.5, 10) + tone(0.35, 5000) + tone(4, 10)))
assert eb.peak(au) >= 4900 and 0.6 < a < 2.0, a
# a noisy room (fan at 800, above SPEECH_MIN): the question still ends ~0.8 s after the speech
a, au = asyncio.run(run(tone(1.0, 800), tone(0.4, 800) + tone(1.2, 6000) + tone(3, 800)))
assert 1.5 < a < 2.6, a

async def follow(during_reply, after, window=1.0):
    """--follow-up: audio while the reply still plays is ignored, then up to `window` s for a question."""
    b = eb.Bridge("x", 1, "http://x", "t", follow_up=window)
    q = asyncio.Queue(); ws = WS()
    for c in split(during_reply): q.put_nowait(c)        # the Echo hearing its own reply
    play_end = __import__("time").monotonic() + 0.3
    async def feed():
        await asyncio.sleep(0.35)
        for c in split(after):
            q.put_nowait(c); await asyncio.sleep(0.016)
    f = asyncio.create_task(feed())
    got = await asyncio.wait_for(b._follow_up_question(q, ws, play_end), 15); f.cancel()
    return got, b"".join(x for x in ws.sent if isinstance(x, bytes)), ws.sent
got, au, sent = asyncio.run(follow(tone(0.5, 7777), tone(0.3, 10) + Q + END))
assert got and sent[-1] == json.dumps({"type": "end_of_speech"}) and eb.peak(au) < 7000 and 1.2 < len(au) / 32000 < 2.5
got, au, sent = asyncio.run(follow(tone(0.5, 7777), tone(3, 10)))
assert not got and not sent
print("question-detection self-check OK")
