"""The Echo answer nudge goes out only when the user said words ALFRED has not answered.

Nudged on noise (music, a video, the reply's own echo), Gemini said "your daily briefing
has been delivered" again and again: each reply opened the next wake. On noise the Echo is
told no reply is coming, so it does not sit 20 s in its thinking lights.
"""

import asyncio
import time
import unittest
from types import SimpleNamespace
from unittest import mock

from main import AlfredLive


class _Session:
    def __init__(self):
        self.sent = []

    async def send_client_content(self, **kw):
        self.sent.append(kw)


def _end_of_speech(last_user_speech, model_active_at, nudge=True):
    live = SimpleNamespace(session=_Session(), _is_speaking=False, _dashboard=mock.Mock(),
                           _last_user_speech=last_user_speech, _model_active_at=model_active_at)
    with mock.patch("main.asyncio.sleep", new=mock.AsyncMock()):
        asyncio.run(AlfredLive._echo_end_of_speech(live, time.monotonic(), nudge=nudge))
    return live.session.sent, live._dashboard.tell_no_reply.called


class TestEchoAnswerNudge(unittest.TestCase):

    def test_words_heard_and_unanswered_get_the_nudge(self):
        now = time.monotonic()
        sent, no_reply = _end_of_speech(last_user_speech=now - 1, model_active_at=now - 10)
        self.assertEqual((len(sent), no_reply), (1, False))

    def test_noise_gets_no_nudge_and_the_echo_stops_waiting(self):
        now = time.monotonic()
        sent, no_reply = _end_of_speech(last_user_speech=now - 10, model_active_at=now - 1)
        self.assertEqual((sent, no_reply), ([], True))

    def test_follow_up_with_words_is_left_to_gemini(self):
        now = time.monotonic()
        sent, no_reply = _end_of_speech(last_user_speech=now - 1, model_active_at=now - 10, nudge=False)
        self.assertEqual((sent, no_reply), ([], False))


if __name__ == "__main__":
    unittest.main()
