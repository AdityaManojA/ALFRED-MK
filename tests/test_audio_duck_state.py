"""A run killed while ducked leaves its original volumes on disk; the next run restores them."""
import json
import importlib.util
import unittest
from unittest.mock import MagicMock, patch

import core.audio_ducker as audio_ducker


def _session(pid, name, vol):
    s = MagicMock()
    s.ProcessId = pid
    s.Process.name.return_value = name
    ctl = MagicMock()
    ctl.GetMasterVolume.return_value = vol
    s._ctl.QueryInterface.return_value = ctl
    return s, ctl


@unittest.skipUnless(importlib.util.find_spec("pycaw"), "pycaw is Windows-only")
class DuckStateTests(unittest.TestCase):
    def setUp(self):
        audio_ducker._original_volumes.clear()
        audio_ducker._names.clear()

    tearDown = setUp

    @patch("core.audio_ducker.platform.system", return_value="Windows")
    def test_duck_saves_original_then_unduck_removes_it(self, _):
        s, ctl = _session(4242, "brave.exe", 0.8)
        with patch("pycaw.pycaw.AudioUtilities.GetAllSessions", return_value=[s]):
            audio_ducker.duck_media_apps(volume_factor=0.3, sync=True)
            saved = json.load(open(audio_ducker._STATE_FILE, encoding="utf-8"))
            self.assertEqual(saved["4242"], {"name": "brave.exe", "volume": 0.8})
            audio_ducker.unduck_media_apps(sync=True)
        self.assertFalse(__import__("os").path.exists(audio_ducker._STATE_FILE))
        audio_ducker._cancel_auto_unduck_watchdog()

    @patch("core.audio_ducker.platform.system", return_value="Windows")
    def test_restore_after_kill_matches_restarted_app_by_name(self, _):
        with open(audio_ducker._STATE_FILE, "w", encoding="utf-8") as f:
            json.dump({"111": {"name": "brave.exe", "volume": 0.8}}, f)
        s, ctl = _session(999, "brave.exe", 0.24)  # Brave restarted: new PID, still lowered
        with patch("pycaw.pycaw.AudioUtilities.GetAllSessions", return_value=[s]):
            restored = audio_ducker.restore_leftover_volumes()
        ctl.SetMasterVolume.assert_called_once_with(0.8, None)
        self.assertEqual(restored, {"brave.exe": 0.8})
        self.assertFalse(__import__("os").path.exists(audio_ducker._STATE_FILE))


if __name__ == "__main__":
    unittest.main()
