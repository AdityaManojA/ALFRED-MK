"""api_keys.json is replaced in one step, so a reader never sees it empty mid-save."""
import tempfile
import unittest
from pathlib import Path

from memory.config_manager import atomic_write


class AtomicWriteTests(unittest.TestCase):
    def test_replaces_content_and_leaves_no_temp_file(self):
        d = Path(tempfile.mkdtemp())
        f = d / "api_keys.json"
        f.write_text('{"gemini_api_key": "old"}', encoding="utf-8")
        atomic_write(f, '{"gemini_api_key": "new"}')
        self.assertEqual(f.read_text(encoding="utf-8"), '{"gemini_api_key": "new"}')
        self.assertFalse((d / "api_keys.json.tmp").exists())


if __name__ == "__main__":
    unittest.main()
