"""Synthetic offline catalog browse, cancel and unavailable branches."""

from hashlib import sha256
import json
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


class BrowseTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.store = self.root / "market"
        self.profile = self.root / "bob"
        self.profile.mkdir()
        self.engine = self.root / "PRIVATE engine"
        self.engine.write_bytes(b"inert selected file")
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

    def browse(self, *args, data=b"", store=None, engine=None):
        command = [sys.executable, "-IBS", str(TOOL), str(store or self.store),
                   str(self.profile), str(engine or self.engine),
                   json.dumps(self.params), *args]
        return subprocess.run(command, input=data, capture_output=True, timeout=10)

    def snapshot(self):
        return {path.relative_to(self.root):
                (path.stat().st_mtime_ns, path.read_bytes() if path.is_file() else None)
                for path in self.root.rglob("*")}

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
        self.assertEqual(plan["local"]["sha256"], sha256(b"inert selected file").hexdigest())
        self.assertTrue(Path(plan["local"]["path"]).samefile(self.engine))
        self.assertTrue(Path(plan["profile"]).samefile(self.profile))
        self.assertTrue(plan["confirmation"])
        self.assertFalse(view["binding_written"])
        self.assertEqual(list(self.profile.iterdir()), [])
        self.assertEqual(self.engine.read_bytes(), b"inert selected file")
        self.assertEqual(self.snapshot(), before)
        self.assertIn(SHARE.encode(), result.stderr)

        text = self.browse(data=(SHARE + "\n").encode())
        self.assertEqual(text.returncode, 0, text.stderr)
        output = text.stdout.decode()
        for label in ("Source: catalog", "Version: 1.0.0", "Permissions:",
                      "trust: external", "execution: not authorized",
                      "Preview before import:", "No binding was written"):
            self.assertIn(label, output)
        self.assertEqual(self.snapshot(), before)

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

        self.catalog("withdraw", "alice", SHARE)
        before = self.snapshot()
        for data in (b"1\n", (SHARE + "\n").encode()):
            with self.subTest(selection=data):
                result = self.browse("--json", data=data)
                self.assertEqual(result.returncode, 1)
                self.assertEqual(result.stdout, b"")
                self.assertIn(b"unavailable:", result.stderr)
                self.assertNotIn(b"Traceback", result.stderr)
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
