"""Isolated synthetic check of binding.py revoke-preview read-only behavior."""

from hashlib import sha256
import json
import os
from pathlib import Path
import sqlite3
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
CONFLICT = ("binding storage conflict or incomplete transaction; preserve the profile "
            "and inspect it")
GENERIC = "check the local file and private profile"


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

    def _run(self, profile, action, *args, raw=b""):
        return subprocess.run(
            [sys.executable, "-IBS", str(TOOL), action, str(profile), DIGEST,
             *map(str, args)], input=raw, capture_output=True, check=False, timeout=15)

    def _bind(self, profile, engine):
        preview = self._run(profile, "preview", engine, raw=RAW)
        self.assertEqual(preview.returncode, 0, preview.stderr)
        token = json.loads(preview.stdout)["confirmation"]
        imported = self._run(profile, "import", engine, "--confirm", token, raw=RAW)
        self.assertEqual(imported.returncode, 0, imported.stderr)

    def _snapshot(self, root, *, include_bytes=True):
        result = {}
        for path in [root, *sorted(root.rglob("*"))]:
            info = path.lstat()
            data = path.read_bytes() if include_bytes and path.is_file() else None
            result[path.relative_to(root)] = (
                info.st_mode, info.st_dev, info.st_ino, info.st_size,
                info.st_mtime_ns, data)
        return result

    def _rejected(self, proc, root):
        self.assertEqual(proc.returncode, 1)
        self.assertEqual(proc.stdout, b"")
        self.assertNotIn(b"Traceback", proc.stderr)
        for value in (str(root), "PRIVATE"):
            self.assertNotIn(value.encode(), proc.stderr)

    def test_revoke_preview_distinguishes_absent_from_corrupt_and_incomplete_store(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            expected = {"bound": False, "sha256": DIGEST, "writes_nothing": True,
                        "impact": IMPACT}
            empty = root / "empty"
            empty.mkdir()
            before = self._snapshot(root)
            absent = self._run(empty, "revoke-preview")
            self.assertEqual(absent.returncode, 0, absent.stderr)
            self.assertEqual(json.loads(absent.stdout), expected)
            self.assertEqual(self._snapshot(root), before)
            self.assertEqual(list(empty.iterdir()), [])

            legacy = root / "legacy"
            legacy.mkdir()
            top = legacy / "engine-bindings-v1.sqlite3"
            top.write_bytes(b"PRIVATE legacy")
            before = self._snapshot(root)
            proc = self._run(legacy, "revoke-preview")
            self._rejected(proc, root)
            self.assertEqual(proc.stderr.splitlines(), [CONFLICT.encode()])
            self.assertEqual(self._snapshot(root), before)
            self.assertFalse((legacy / ".plinth-engine-bindings-v1").exists())

            incomplete = root / "incomplete"
            incomplete.mkdir()
            (incomplete / ".plinth-engine-bindings-v1").mkdir(mode=0o700)
            before = self._snapshot(root)
            proc = self._run(incomplete, "revoke-preview")
            self._rejected(proc, root)
            self.assertEqual(proc.stderr.splitlines(), [GENERIC.encode()])
            self.assertEqual(self._snapshot(root), before)

            for variant in ("header", "sidecar"):
                profile = root / ("corrupt-" + variant)
                profile.mkdir()
                engine = root / ("engine-" + variant)
                engine.write_bytes(b"PRIVATE inert")
                self._bind(profile, engine)
                db = profile / ".plinth-engine-bindings-v1" / "engine-bindings-v1.sqlite3"
                if variant == "header":
                    data = bytearray(db.read_bytes())
                    data[0] ^= 0xFF
                    db.write_bytes(data)
                else:
                    (db.parent / (db.name + "-journal")).write_bytes(b"extra")
                before = self._snapshot(root)
                proc = self._run(profile, "revoke-preview")
                self._rejected(proc, root)
                self.assertEqual(proc.stderr.splitlines(), [CONFLICT.encode()])
                self.assertEqual(self._snapshot(root), before)

    def test_revoke_preview_rejects_occupied_store_and_does_not_replace_confirmed_revoke(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            profile = root / "PRIVATE-profile"
            profile.mkdir()
            engine = root / "PRIVATE-engine"
            engine.write_bytes(b"PRIVATE inert")
            self._bind(profile, engine)
            db_path = profile / ".plinth-engine-bindings-v1" / "engine-bindings-v1.sqlite3"
            before = self._snapshot(root)
            conn = sqlite3.connect(db_path)
            try:
                conn.execute("BEGIN EXCLUSIVE")
                self.assertEqual(sorted(p.name for p in db_path.parent.iterdir()),
                                 ["engine-bindings-v1.sqlite3", "owner"])
                locked = self._snapshot(root, include_bytes=False)
                proc = self._run(profile, "revoke-preview")
                self._rejected(proc, root)
                self.assertEqual(proc.stderr.splitlines(), [GENERIC.encode()])
                self.assertEqual(self._snapshot(root, include_bytes=False), locked)
            finally:
                conn.execute("ROLLBACK")
                conn.close()
            after = self._run(profile, "revoke-preview")
            self.assertEqual(after.returncode, 0, after.stderr)
            payload = json.loads(after.stdout)
            self.assertEqual(payload, {"bound": True, "sha256": DIGEST,
                                       "writes_nothing": True, "impact": IMPACT})
            self.assertNotIn("confirmation", payload)
            self.assertEqual(self._snapshot(root), before)

            unconfirmed = self._run(profile, "revoke")
            self.assertEqual(unconfirmed.returncode, 1)
            self.assertEqual(unconfirmed.stdout, b"")
            self.assertNotIn(b"Traceback", unconfirmed.stderr)
            self.assertTrue(unconfirmed.stderr.startswith(b"usage: binding.py"),
                            unconfirmed.stderr)
            for value in (str(root), profile.name, engine.name, "PRIVATE"):
                self.assertNotIn(value.encode(), unconfirmed.stderr)
            self.assertEqual(self._snapshot(root), before)
            still_bound = self._run(profile, "revoke-preview")
            self.assertEqual(still_bound.returncode, 0, still_bound.stderr)
            self.assertEqual(json.loads(still_bound.stdout)["bound"], True)
            self.assertEqual(self._snapshot(root), before)

    @unittest.skipUnless(os.name == "posix", "POSIX ownership and mode checks")
    def test_revoke_preview_rejects_unreadable_and_wrong_mode_posix(self):
        if hasattr(os, "geteuid") and os.geteuid() == 0:
            self.skipTest("POSIX permission check requires a non-root user")
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            profile = root / "PRIVATE-profile"
            profile.mkdir()
            engine = root / "PRIVATE-engine"
            engine.write_bytes(b"PRIVATE inert")
            self._bind(profile, engine)
            store = profile / ".plinth-engine-bindings-v1"
            db = store / "engine-bindings-v1.sqlite3"
            original_mode = store.stat().st_mode & 0o777
            os.chmod(store, 0o777)
            try:
                before = self._snapshot(root)
                proc = self._run(profile, "revoke-preview")
                self._rejected(proc, root)
                self.assertEqual(proc.stderr.splitlines(), [CONFLICT.encode()])
                self.assertEqual(self._snapshot(root), before)
            finally:
                os.chmod(store, original_mode)

            before_full = self._snapshot(root)
            db_mode = db.stat().st_mode & 0o777
            os.chmod(db, 0)
            try:
                before_stat = self._snapshot(root, include_bytes=False)
                proc = self._run(profile, "revoke-preview")
                self._rejected(proc, root)
                self.assertEqual(proc.stderr.splitlines(), [GENERIC.encode()])
                self.assertEqual(self._snapshot(root, include_bytes=False), before_stat)
            finally:
                os.chmod(db, db_mode)
            self.assertEqual(self._snapshot(root), before_full)

    @unittest.skipUnless(os.name == "posix", "POSIX traversal permission check")
    def test_revoke_preview_rejects_unsearchable_profile_posix(self):
        if hasattr(os, "geteuid") and os.geteuid() == 0:
            self.skipTest("POSIX permission check requires a non-root user")
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            profile = root / "PRIVATE-profile"
            empty = root / "PRIVATE-empty"
            profile.mkdir()
            empty.mkdir()
            engine = root / "PRIVATE-engine"
            engine.write_bytes(b"PRIVATE inert")
            self._bind(profile, engine)

            normal_empty = self._run(empty, "revoke-preview")
            self.assertEqual(normal_empty.returncode, 0, normal_empty.stderr)
            self.assertEqual(json.loads(normal_empty.stdout),
                             {"bound": False, "sha256": DIGEST,
                              "writes_nothing": True, "impact": IMPACT})
            self.assertEqual(list(empty.iterdir()), [])

            before = self._snapshot(root)
            profile_mode = profile.stat().st_mode & 0o777
            empty_mode = empty.stat().st_mode & 0o777
            os.chmod(profile, 0o600)
            try:
                proc = self._run(profile, "revoke-preview")
                self._rejected(proc, root)
                self.assertEqual(proc.stderr.splitlines(), [GENERIC.encode()])
            finally:
                os.chmod(profile, profile_mode)
            self.assertEqual(self._snapshot(root), before)

            os.chmod(empty, 0o600)
            try:
                proc = self._run(empty, "revoke-preview")
                self._rejected(proc, root)
                self.assertEqual(proc.stderr.splitlines(), [GENERIC.encode()])
            finally:
                os.chmod(empty, empty_mode)
            self.assertEqual(self._snapshot(root), before)

            still = self._run(profile, "revoke-preview")
            self.assertEqual(still.returncode, 0, still.stderr)
            self.assertEqual(json.loads(still.stdout),
                             {"bound": True, "sha256": DIGEST,
                              "writes_nothing": True, "impact": IMPACT})
            self.assertEqual(self._snapshot(root), before)

    def test_revoke_preview_keeps_reference_when_selected_file_missing_or_replaced(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            profile = root / "PRIVATE-profile"
            profile.mkdir()
            engine = root / "PRIVATE-engine"
            engine.write_bytes(b"original inert content")
            self._bind(profile, engine)
            expected = {"bound": True, "sha256": DIGEST, "writes_nothing": True,
                        "impact": IMPACT}

            ok = self._run(profile, "check", engine)
            self.assertEqual(ok.returncode, 0, ok.stderr)

            profile_before = self._snapshot(profile)
            engine.unlink()
            missing_preview = self._run(profile, "revoke-preview")
            self.assertEqual(missing_preview.returncode, 0, missing_preview.stderr)
            missing_payload = json.loads(missing_preview.stdout)
            self.assertEqual(missing_payload, expected)
            self.assertEqual(set(missing_payload),
                             {"bound", "sha256", "writes_nothing", "impact"})
            self.assertIn("not start authorization", missing_payload["impact"])
            self.assertIn("not an uninstall", missing_payload["impact"])
            self.assertNotIn(b"PRIVATE", missing_preview.stdout)
            self.assertNotIn(str(root).encode(), missing_preview.stdout)
            self.assertEqual(self._snapshot(profile), profile_before)
            self.assertFalse(engine.exists())

            missing_check = self._run(profile, "check", engine)
            self.assertEqual(missing_check.returncode, 1)
            self.assertEqual(missing_check.stdout, b"")
            self.assertNotIn(b"Traceback", missing_check.stderr)
            self.assertEqual(missing_check.stderr.splitlines(), [GENERIC.encode()])
            for value in (str(root), profile.name, engine.name, "PRIVATE"):
                self.assertNotIn(value.encode(), missing_check.stderr)

            engine.write_bytes(b"replaced inert content")
            replaced_before = self._snapshot(profile)
            replaced_preview = self._run(profile, "revoke-preview")
            self.assertEqual(replaced_preview.returncode, 0, replaced_preview.stderr)
            self.assertEqual(json.loads(replaced_preview.stdout), expected)
            self.assertEqual(self._snapshot(profile), replaced_before)
            self.assertEqual(engine.read_bytes(), b"replaced inert content")

            replaced_check = self._run(profile, "check", engine)
            self.assertEqual(replaced_check.returncode, 1)
            self.assertEqual(replaced_check.stdout, b"")
            self.assertNotIn(b"Traceback", replaced_check.stderr)
            self.assertEqual(replaced_check.stderr.splitlines(),
                             [b"binding changed or stale"])
            for value in (str(root), profile.name, engine.name, "PRIVATE"):
                self.assertNotIn(value.encode(), replaced_check.stderr)

    def test_revoke_preview_two_profiles_sharing_selected_file_is_read_only(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            profile_a = root / "PRIVATE-profile-a"
            profile_b = root / "PRIVATE-profile-b"
            profile_a.mkdir()
            profile_b.mkdir()
            shared = root / "PRIVATE-shared-engine"
            shared_bytes = b"PRIVATE inert shared selection"
            shared.write_bytes(shared_bytes)
            shared_info = shared.stat()
            self._bind(profile_a, shared)
            self._bind(profile_b, shared)
            before = self._snapshot(root)
            expected = {"bound": True, "sha256": DIGEST, "writes_nothing": True,
                        "impact": IMPACT}

            for profile, other in ((profile_a, profile_b), (profile_b, profile_a)):
                proc = self._run(profile, "revoke-preview")
                self.assertEqual(proc.returncode, 0, proc.stderr)
                payload = json.loads(proc.stdout)
                self.assertEqual(payload, expected)
                self.assertEqual(set(payload),
                                 {"bound", "sha256", "writes_nothing", "impact"})
                self.assertIn("other profiles", payload["impact"])
                self.assertIn("selected file", payload["impact"])
                self.assertIn("not an uninstall", payload["impact"])
                for value in (str(root), str(profile), str(other), str(shared),
                              profile.name, other.name, shared.name, "PRIVATE"):
                    self.assertNotIn(value.encode(), proc.stdout)
                for forbidden_key in (b'"profile"', b'"local"', b'"path"',
                                      b'"confirmation"', b'"token"',
                                      b'"start_confirmation"', b'"source"',
                                      b'"author"', b'"verified"', b'"trust"',
                                      b'"support"'):
                    self.assertNotIn(forbidden_key, proc.stdout)
                self.assertEqual(self._snapshot(root), before)

            for profile in (profile_a, profile_b):
                check = self._run(profile, "check", shared)
                self.assertEqual(check.returncode, 0, check.stderr)
                self.assertEqual(json.loads(check.stdout), {
                    "bound": True, "id": "firefly-demo", "version": "1.0.0",
                    "sha256": DIGEST, "trust": "external", "support": "unknown"})
            self.assertEqual(self._snapshot(root), before)
            after_info = shared.stat()
            self.assertEqual((after_info.st_dev, after_info.st_ino, after_info.st_size,
                              after_info.st_mtime_ns),
                             (shared_info.st_dev, shared_info.st_ino, shared_info.st_size,
                              shared_info.st_mtime_ns))
            self.assertEqual(shared.read_bytes(), shared_bytes)


if __name__ == "__main__":
    unittest.main()
