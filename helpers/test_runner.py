import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
import runner

class BatchProtocolTests(unittest.TestCase):
    def test_batch_keeps_order_and_per_file_errors(self):
        with tempfile.TemporaryDirectory() as folder:
            a = Path(folder) / "a.txt"; a.write_text("hello")
            missing = Path(folder) / "missing.txt"
            result = runner.extract_batch([str(a), str(missing)], "text")
            self.assertEqual([item["path"] for item in result], [str(a), str(missing)])
            self.assertIn("feature", result[0]); self.assertIn("error", result[1])
    def test_batch_bounds(self):
        for paths in [[], ["x"] * 9, "not a list", [1]]:
            with self.assertRaises(ValueError): runner.extract_batch(paths, "text")
