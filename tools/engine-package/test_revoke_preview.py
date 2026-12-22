"""Isolated synthetic check of binding.py revoke-preview read-only behavior."""

from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
TOOL = HERE / "binding.py"
RAW = (HERE / "firefly.json").read_bytes()
DIGEST = sha256(RAW).hexdigest()
IMPACT = (
    "Revoking clears only the active local reference for this package in this profile; "
    "it keeps the stored public package bytes, other bindings and other profiles, and the "
    "selected file. It is not start authorization and is not an uninstall."
)


class RevokePreviewTests(unittest.TestCase):
    def test_revoke_preview_is_read_only_without_tokens_or_identity(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            profile_a = root / "PRIVATE-profile-a"
            profile_b = root / "PRIVATE-profile-b"
            profile_empty = root / "PRIVATE-profile-empty"
            for profile in (profile_a, profile_b, profile_empty):
                profile.mkdir()
            file_a = root / "PRIVATE-file-a"
            file_b = root / "PRIVATE-file-b"
            file_a.write_bytes(b"PRIVATE inert A")
            file_b.write_bytes(b"PRIVATE inert B")

            def cli(profile, action, *args, raw=b""):
                proc = subprocess.run(
                    [sys.executable, "-IBS", str(TOOL), action, str(profile), DIGEST,
                     *map(str, args)], input=raw, capture_output=True, check=False)
                self.assertEqual(proc.returncode, 0, proc.stderr)
                return json.loads(proc.stdout), proc.stdout

            for profile, selected in ((profile_a, file_a), (profile_b, file_b)):
                preview, _ = cli(profile, "preview", selected, raw=RAW)
                self.assertNotIn("start_confirmation", preview)
                imported, _ = cli(profile, "import", selected, "--confirm",
                                  preview["confirmation"], raw=RAW)
                self.assertEqual((imported["bound"], imported["sha256"], imported["trust"]),
                                 (True, DIGEST, "external"))
                self.assertNotIn("start_confirmation", imported)

            def snapshot():
                result = {}
                for path in [root, *sorted(root.rglob("*"))]:
                    info = path.lstat()
                    result[path.relative_to(root)] = (
                        info.st_mode, info.st_dev, info.st_ino, info.st_size,
                        info.st_mtime_ns, path.read_bytes() if path.is_file() else None)
                return result

            before = snapshot()
            expected = {"bound": False, "sha256": DIGEST, "writes_nothing": True,
                        "impact": IMPACT}

            absent, absent_raw = cli(profile_empty, "revoke-preview")
            self.assertEqual(absent, expected)
            self.assertEqual(list(profile_empty.iterdir()), [])

            bound_a, raw_a = cli(profile_a, "revoke-preview")
            self.assertEqual(bound_a, dict(expected, bound=True))
            self.assertEqual(snapshot(), before)

            for raw in (raw_a, absent_raw):
                self.assertNotIn(str(root).encode(), raw)
                for private in ("PRIVATE", profile_a.name, profile_b.name,
                                profile_empty.name, file_a.name, file_b.name):
                    self.assertNotIn(private.encode(), raw)
                for forbidden_key in (b'"profile"', b'"local"', b'"path"',
                                      b'"confirmation"', b'"token"',
                                      b'"start_confirmation"', b'"source"',
                                      b'"author"', b'"verified"', b'"trust"',
                                      b'"support"'):
                    self.assertNotIn(forbidden_key, raw)
                self.assertNotIn(b"Traceback", raw)
                self.assertEqual(set(json.loads(raw)),
                                 {"bound", "sha256", "writes_nothing", "impact"})

            bound_b, raw_b = cli(profile_b, "revoke-preview")
            self.assertEqual(bound_b, dict(expected, bound=True))
            self.assertEqual(snapshot(), before)
            self.assertNotIn(profile_a.name.encode(), raw_b)
            self.assertNotIn(profile_empty.name.encode(), raw_b)
            self.assertEqual(list(profile_empty.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
