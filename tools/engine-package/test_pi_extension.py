"""Run the offline Pi extension simulation; no Pi runtime or plugin load."""

from pathlib import Path
import shutil
import subprocess
import unittest

HERE = Path(__file__).resolve().parent


class PiExtensionOffline(unittest.TestCase):
    def test_offline_simulation_matches_recorded_interface(self):
        node = shutil.which("node")
        if node is None:
            self.skipTest("Node.js unavailable for offline extension simulation")
        result = subprocess.run(
            [node, str(HERE / "pi" / "offline_simulation.mjs")],
            capture_output=True, text=True, timeout=60, check=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("offline simulation (no Pi runtime, no plugin load): ok",
                      result.stdout)
        self.assertIn("35 rejected requests and abort/refusal paths passed",
                      result.stdout)
        self.assertIn("templates:", result.stdout)
        self.assertIn("changes:", result.stdout)
        self.assertIn("recovery:", result.stdout)
        self.assertIn("preview_formats_usable", result.stdout)
        self.assertIn("matches_author_pec", result.stdout)
        self.assertIn("matches_author_export", result.stdout)
        self.assertIn("export-preview:", result.stdout)
        self.assertIn("matches_same_template_pec", result.stdout)


if __name__ == "__main__":
    unittest.main()
