"""Synthetic offline catalog browse, cancel and unavailable branches."""

from hashlib import sha256
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TOOL = Path(__file__).with_name("browse.py")
CATALOG = Path(__file__).with_name("private_catalog.py")
FIREFLY = ROOT / "tools/engine-package/firefly.json"
RAW = FIREFLY.read_bytes()
SHA = sha256(RAW).hexdigest()
SHARE = "alice/firefly-demo@1.0.0"
SECRET = b"secret-body-9f3a"


class BrowseTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.store = self.root / "market"
        self.profile = self.root / "bob"
        self.profile.mkdir()
        self.engine = self.root / "PRIVATE engine"
        self.engine.write_bytes(SECRET)
        self.params = {"build": str(self.root / "build"),
                       "model": str(self.root / "model.gguf"),
                       "format": "basalt_pack", "port": 9012,
                       "context": 4096, "gpu_layers": 0}
        self.catalog("init")
        self.catalog("submit", "alice", SHA, data=RAW)

    def catalog(self, *args, data=b""):
        proc = subprocess.run([sys.executable, "-IBS", str(CATALOG), str(self.store),
                               *map(str, args)], input=data, capture_output=True, timeout=10)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        return proc.stdout if args[0] == "fetch" else json.loads(proc.stdout)

    def browse(self, *args, data=b"", store=None, profile=None, engine=None, params=None):
        command = [sys.executable, "-IBS", str(TOOL),
                   str(self.store if store is None else store),
                   str(self.profile if profile is None else profile),
                   str(self.engine if engine is None else engine),
                   json.dumps(self.params if params is None else params), *args]
        return subprocess.run(command, input=data, capture_output=True, timeout=10)

    def snapshot(self, skip_content=()):
        # Read-only lock/restore may advance atime; content, modes, mtimes,
        # ctimes and identities must stay unchanged.
        skip = {Path(path) for path in skip_content}
        result = {}
        for path in self.root.rglob("*"):
            info = path.stat()
            result[path.relative_to(self.root)] = (
                info.st_mode, info.st_ctime_ns, info.st_mtime_ns, info.st_ino,
                path.read_bytes() if path.is_file() and path not in skip else None)
        return result

    def test_browse_select_shows_metadata_permissions_and_preview_without_writing(self):
        before = self.snapshot()
        result = self.browse("--json", data=b"1\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        view = json.loads(result.stdout)
        self.assertEqual(view["status"], "selected")
        self.assertEqual(view["source"], "catalog")
        self.assertEqual(view["version"], "1.0.0")
        self.assertEqual(view["selection"]["share"], SHARE)
        permissions = view["permissions"]
        self.assertEqual(permissions["trust"], "external")
        self.assertFalse(permissions["verified"])
        self.assertFalse(permissions["execution_authorized"])
        self.assertFalse(permissions["installation_authorized"])
        self.assertFalse(permissions["network_access"])
        self.assertFalse(permissions["trust_written"])
        self.assertFalse(permissions["filesystem_permissions_changed"])
        self.assertFalse(permissions["binding_written"])
        self.assertTrue(permissions["import_requires_separate_confirmation"])
        plan = view["preview"]
        self.assertEqual(plan["package"]["source"], "catalog")
        self.assertEqual(plan["package"]["version"], "1.0.0")
        self.assertFalse(plan["package"]["verified"])
        self.assertEqual(plan["preview"]["trust"], "external")
        self.assertEqual(plan["preview"]["support"], "unknown")
        self.assertEqual(plan["preview"]["format"], "basalt_pack")
        self.assertFalse(plan["preview"]["declared"])
        self.assertEqual(plan["local"]["sha256"], sha256(SECRET).hexdigest())
        self.assertTrue(Path(plan["local"]["path"]).samefile(self.engine))
        self.assertTrue(Path(plan["profile"]).samefile(self.profile))
        self.assertTrue(plan["confirmation"])
        self.assertFalse(view["binding_written"])
        self.assertEqual(list(self.profile.iterdir()), [])
        self.assertEqual(self.engine.read_bytes(), SECRET)
        self.assertEqual(self.snapshot(), before)
        self.assertIn(SHARE.encode(), result.stderr)
        self.assertNotIn(SECRET, result.stdout + result.stderr)

        text = self.browse(data=(SHARE + "\n").encode())
        self.assertEqual(text.returncode, 0, text.stderr)
        output = text.stdout.decode()
        for label in ("Source: catalog", "Version: 1.0.0", "Permissions:",
                      "trust: external", "execution: not authorized",
                      "Preview before import:", "No binding was written"):
            self.assertIn(label, output)
        self.assertNotIn(SECRET.decode(), output + text.stderr.decode())
        self.assertEqual(self.snapshot(), before)

    def test_browse_lists_and_selects_versions_by_number_and_share_without_swap(self):
        newer = RAW.replace(b"1.0.0", b"2.0.0")
        newer_sha = sha256(newer).hexdigest()
        self.catalog("submit", "alice", newer_sha, data=newer)
        before = self.snapshot()
        by_number = self.browse("--json", data=b"2\n")
        self.assertEqual(by_number.returncode, 0, by_number.stderr)
        view = json.loads(by_number.stdout)
        self.assertEqual(view["selection"]["share"], "alice/firefly-demo@2.0.0")
        self.assertEqual(view["version"], "2.0.0")
        self.assertEqual(view["preview"]["package"]["sha256"], newer_sha)
        self.assertIn(b"1. alice/firefly-demo@1.0.0", by_number.stderr)
        self.assertIn(b"2. alice/firefly-demo@2.0.0", by_number.stderr)
        by_share = self.browse("--json", data=(SHARE + "\n").encode())
        self.assertEqual(by_share.returncode, 0, by_share.stderr)
        first = json.loads(by_share.stdout)
        self.assertEqual(first["selection"]["share"], SHARE)
        self.assertEqual(first["version"], "1.0.0")
        self.assertEqual(first["preview"]["package"]["sha256"], SHA)
        self.assertEqual(list(self.profile.iterdir()), [])
        self.assertEqual(self.snapshot(), before)

    def test_browse_holds_lock_and_catalog_change_cannot_switch_package(self):
        before = self.snapshot()
        owner = self.store / "owner"
        # A Windows byte-range lock denies reads of the locked owner byte from
        # another process. Compare all other content and owner metadata while
        # the browser holds the lock, then compare full bytes after it exits.
        locked_before = self.snapshot(skip_content=(owner,)) if os.name == "nt" else before
        proc = subprocess.Popen(
            [sys.executable, "-IBS", str(TOOL), str(self.store), str(self.profile),
             str(self.engine), json.dumps(self.params), "--json"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            first = proc.stderr.readline()
            second = proc.stderr.readline()
            self.assertIn(b"Available packages:", first)
            self.assertIn(SHARE.encode(), second)
            blocked = subprocess.run(
                [sys.executable, "-IBS", str(CATALOG), str(self.store),
                 "withdraw", "alice", SHARE], capture_output=True, timeout=10)
            self.assertEqual(blocked.returncode, 1)
            self.assertIn(b"catalog busy", blocked.stderr)
            if os.name == "nt":
                self.assertEqual(self.snapshot(skip_content=(owner,)), locked_before)
            else:
                self.assertEqual(self.snapshot(), before)
            proc.stdin.write(b"1\n")
            proc.stdin.flush()
            proc.stdin.close()
            stdout = proc.stdout.read()
            stderr = proc.stderr.read()
            self.assertEqual(proc.wait(timeout=10), 0)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=10)
            if proc.stdin is not None and not proc.stdin.closed:
                proc.stdin.close()
            proc.stdout.close()
            proc.stderr.close()
        view = json.loads(stdout)
        self.assertEqual(view["selection"]["share"], SHARE)
        self.assertEqual(view["version"], "1.0.0")
        self.assertIn(b"Select a package number or share", stderr)
        self.assertEqual(self.snapshot(), before)
        # The browse command released its lock; a later catalog command opens it.
        self.assertEqual(self.catalog("search")[0]["share"], SHARE)

    def test_browse_cancel_leaves_inputs_untouched(self):
        before = self.snapshot()
        for data in (b"\n", b"q\n"):
            with self.subTest(data=data):
                result = self.browse("--json", data=data)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(json.loads(result.stdout),
                                 {"status": "cancelled", "binding_written": False})
                self.assertEqual(list(self.profile.iterdir()), [])
                self.assertEqual(self.snapshot(), before)
                self.assertNotIn(SECRET, result.stdout + result.stderr)
        text = self.browse(data=b"\n")
        self.assertEqual(text.returncode, 0, text.stderr)
        self.assertIn("Cancelled", text.stdout.decode())

    def test_browse_unavailable_branches_leave_no_writes(self):
        before = self.snapshot()
        missing_engine = self.root / "missing engine"
        result = self.browse("--json", data=b"1\n", engine=missing_engine)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, b"")
        self.assertIn(b"unavailable:", result.stderr)
        self.assertNotIn(b"Traceback", result.stderr)
        self.assertEqual(list(self.profile.iterdir()), [])
        self.assertEqual(self.snapshot(), before)

        bad = dict(self.params, key="secret-token-540")
        result = self.browse("--json", data=b"1\n", params=bad)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, b"")
        self.assertIn(b"unavailable:", result.stderr)
        self.assertNotIn(b"secret-token-540", result.stderr)
        self.assertNotIn(b"Traceback", result.stderr)
        self.assertEqual(list(self.profile.iterdir()), [])
        self.assertEqual(self.snapshot(), before)

        inside_engine = self.store / "catalog"
        result = self.browse("--json", data=b"1\n", engine=inside_engine)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, b"")
        self.assertIn(b"unavailable:", result.stderr)
        self.assertIn(b"outside the catalog", result.stderr)
        self.assertEqual(self.snapshot(), before)
        inside_profile = self.store / "inside profile"
        result = self.browse("--json", data=b"1\n", profile=inside_profile)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, b"")
        self.assertIn(b"unavailable:", result.stderr)
        self.assertIn(b"outside the catalog", result.stderr)
        self.assertFalse(inside_profile.exists())
        self.assertEqual(self.snapshot(), before)

        self.catalog("withdraw", "alice", SHARE)
        before = self.snapshot()
        for data in (b"1\n", (SHARE + "\n").encode()):
            with self.subTest(selection=data):
                result = self.browse("--json", data=data)
                self.assertEqual(result.returncode, 1)
                self.assertEqual(result.stdout, b"")
                self.assertIn(b"unavailable:", result.stderr)
                self.assertNotIn(b"Traceback", result.stderr)
                self.assertNotIn(SECRET, result.stderr)
                self.assertEqual(list(self.profile.iterdir()), [])
                self.assertEqual(self.snapshot(), before)

        missing_store = self.root / "missing catalog"
        result = self.browse("--json", data=b"1\n", store=missing_store)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, b"")
        self.assertIn(b"unavailable:", result.stderr)
        self.assertNotIn(b"Traceback", result.stderr)
        self.assertFalse(missing_store.exists())
        self.assertEqual(list(self.profile.iterdir()), [])
        self.assertEqual(self.snapshot(), before)


if __name__ == "__main__":
    unittest.main()
