"""Isolated synthetic check of real Pi extension export-preview/export encoding."""

from pathlib import Path
import shutil
import subprocess
import unittest

HERE = Path(__file__).resolve().parent


class PiExtensionExportEncoding(unittest.TestCase):
    def test_export_preview_export_chinese_non_bmp_and_no_private_echo(self):
        node = shutil.which("node")
        if node is None:
            self.skipTest("Node.js unavailable for offline extension encoding check")
        result = subprocess.run(
            [node, str(HERE / "pi" / "test_export_encoding.mjs")],
            capture_output=True, text=True, timeout=60, check=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("export-preview/export unicode cross-language bytes and digest: ok",
                      result.stdout)
        self.assertIn("private-field errors had no echo: ok", result.stdout)


if __name__ == "__main__":
    unittest.main()
