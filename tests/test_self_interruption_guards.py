"""Guards that stop ALFRED cutting off its own replies.

The Live server treats any input arriving while it generates as the user cutting
in, and drops the rest of the reply. These tests pin the three guards:
1. the app's own prompts wait until the model's turn has finished,
2. unsent microphone audio is dropped when a reply starts playing,
3. every interruption logs where it came from.
"""
import asyncio
import os
import time
import unittest
from unittest.mock import AsyncMock, MagicMock, patch

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import main
from main import JarvisLive


def _make_app() -> JarvisLive:
    ui = MagicMock()
    ui.muted = False
    return JarvisLive(ui)


class TestModelTurnTracking(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.app = _make_app()
        self.app._loop = asyncio.get_running_loop()
        # No recent user speech, so only the model-turn flag decides idleness.
        self.app._last_user_speech = time.monotonic() - 60

    async def test_idle_when_no_turn_is_in_flight(self):
        self.assertFalse(self.app._model_turn_in_flight())
        self.assertTrue(await self.app._wait_for_foreground_idle(timeout=0.3))

    async def test_not_idle_while_model_turn_is_in_flight(self):
        self.app._note_model_turn(True)
        self.assertTrue(self.app._model_turn_in_flight())
        self.assertFalse(await self.app._wait_for_foreground_idle(timeout=0.3))

    async def test_idle_again_once_turn_completes(self):
        self.app._note_model_turn(True)
        self.app._note_model_turn(False)
        self.assertTrue(await self.app._wait_for_foreground_idle(timeout=0.3))

    async def test_stale_turn_does_not_block_forever(self):
        self.app._note_model_turn(True)
        self.app._model_turn_touched = time.monotonic() - (main.MODEL_TURN_STALE_S + 1)
        self.assertFalse(self.app._model_turn_in_flight())
        self.assertTrue(await self.app._wait_for_foreground_idle(timeout=0.3))

    async def test_stop_while_idle_does_not_swallow_the_next_reply(self):
        self.app.interrupt("test")
        self.assertFalse(self.app._interrupted)
        self.app._note_model_turn(True)
        self.app.interrupt("test")
        self.assertTrue(self.app._interrupted)

    async def test_announcement_waits_for_the_reply_to_end(self):
        self.app.session = MagicMock()
        self.app.session.send_client_content = AsyncMock()
        self.app._note_model_turn(True)
        self.app.announce("The tea timer is finished.")
        await asyncio.sleep(0.4)
        self.app.session.send_client_content.assert_not_called()
        self.app._note_model_turn(False)
        await asyncio.sleep(0.6)
        self.app.session.send_client_content.assert_called_once()

    async def test_app_prompt_is_held_back_during_a_reply(self):
        self.app.session = MagicMock()
        self.app.session.send_client_content = AsyncMock()
        self.app._turn_done_event = asyncio.Event()
        self.app._note_model_turn(True)
        sent = await self.app._send_proactive_prompt("CPU alert", timeout=0.3)
        self.assertFalse(sent)
        self.app.session.send_client_content.assert_not_called()

    async def test_app_prompt_goes_out_when_idle_and_marks_turn_in_flight(self):
        self.app.session = MagicMock()
        self.app.session.send_client_content = AsyncMock()
        self.app._turn_done_event = asyncio.Event()

        async def _complete_turn(*_a, **_k):
            self.app._turn_done_event.set()

        self.app.session.send_client_content.side_effect = _complete_turn
        sent = await self.app._send_proactive_prompt("CPU alert", timeout=1.0)
        self.assertTrue(sent)
        self.app.session.send_client_content.assert_called_once()
        self.assertTrue(self.app._model_turn_in_flight())
        self.assertGreater(self.app._last_app_prompt, 0.0)


class TestStaleMicFlush(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.app = _make_app()
        self.app.out_queue = asyncio.Queue(maxsize=200)
        for _ in range(5):
            self.app.out_queue.put_nowait({"data": b"\x00\x00", "mime_type": "audio/pcm"})

    async def test_flush_drops_everything_queued(self):
        self.assertEqual(self.app._flush_stale_mic(), 5)
        self.assertTrue(self.app.out_queue.empty())

    async def test_flush_leaves_phone_audio_alone(self):
        self.app._phone_active = True
        self.assertEqual(self.app._flush_stale_mic(), 0)
        self.assertEqual(self.app.out_queue.qsize(), 5)


class TestInterruptSourceIsLogged(unittest.IsolatedAsyncioTestCase):
    async def test_interrupt_logs_its_source_and_audio_state(self):
        app = _make_app()
        app.audio_in_queue = asyncio.Queue()
        app._turn_done_event = asyncio.Event()
        with patch.object(main, "_tlog") as tlog:
            app.interrupt("unit test")
        lines = [str(c.args[2]) for c in tlog.call_args_list if len(c.args) >= 3]
        source_lines = [line for line in lines if line.startswith("Interrupt source: unit test")]
        self.assertEqual(len(source_lines), 1)
        self.assertIn("mic backlog=", source_lines[0])
        self.assertIn("last app prompt", source_lines[0])


if __name__ == "__main__":
    unittest.main()
