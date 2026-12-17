"""The Echo answer nudge goes out only when the user said words ALFRED has not answered.

Nudged on noise (music, a video, the reply's own echo), Gemini said "your daily briefing
has been delivered" again and again: each reply opened the next wake.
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


def _nudge(last_user_speech, model_active_at):
    live = SimpleNamespace(session=_Session(), _is_speaking=False,
                           _last_user_speech=last_user_speech, _model_active_at=model_active_at)
    with mock.patch("main.asyncio.sleep", new=mock.AsyncMock()):
        asyncio.run(AlfredLive._echo_end_of_speech(live, time.monotonic()))
    return live.session.sent


class TestEchoAnswerNudge(unittest.TestCase):

    def test_words_heard_and_unanswered_get_the_nudge(self):
        now = time.monotonic()
        self.assertEqual(len(_nudge(last_user_speech=now - 1, model_active_at=now - 10)), 1)

    def test_noise_with_no_words_gets_no_nudge(self):
        now = time.monotonic()
        self.assertEqual(_nudge(last_user_speech=now - 10, model_active_at=now - 1), [])


if __name__ == "__main__":
    unittest.main()
