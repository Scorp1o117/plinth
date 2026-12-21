"""Synthetic offline catalog browse, cancel and unavailable branches."""

from hashlib import sha256
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
TOOL = Path(__file__).with_name("browse.py")
CATALOG = Path(__file__).with_name("private_catalog.py")
FIREFLY = ROOT / "tools/engine-package/firefly.json"
RAW = FIREFLY.read_bytes()
SHA = sha256(RAW).hexdigest()
SHARE = "alice/firefly-demo@1.0.0"
SECRET = b"secret-body-9f3a"

with patch.object(sys, "path", [str(ROOT), *sys.path]):
    from scripts.plugin_market import browse as browser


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

    def start_browse(self):
        return subprocess.Popen(
            [sys.executable, "-IBS", str(TOOL), str(self.store), str(self.profile),
             str(self.engine), json.dumps(self.params), "--json"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def finish_browse(self, proc, data):
        try:
            proc.stdin.write(data)
            proc.stdin.flush()
            proc.stdin.close()
            stdout = proc.stdout.read()
            stderr = proc.stderr.read()
            returncode = proc.wait(timeout=10)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=10)
            if proc.stdin is not None and not proc.stdin.closed:
                proc.stdin.close()
            proc.stdout.close()
            proc.stderr.close()
        return returncode, stdout, stderr

    def snapshot(self):
        # Read-only lock/restore may advance atime; content, modes, mtimes,
        # ctimes and identities must stay unchanged.
        result = {}
        for path in self.root.rglob("*"):
            info = path.stat()
            result[path.relative_to(self.root)] = (
                info.st_mode, info.st_ctime_ns, info.st_mtime_ns, info.st_ino,
                path.read_bytes() if path.is_file() else None)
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

    def test_browse_releases_lock_while_waiting_and_rejects_stale_withdrawal(self):
        newer = RAW.replace(b"1.0.0", b"2.0.0")
        newer_sha = sha256(newer).hexdigest()
        self.catalog("submit", "alice", newer_sha, data=newer)
        proc = self.start_browse()
        first = proc.stderr.readline()
        self.assertIn(b"Available packages:", first)
        # The listing lock is released before the menu is printed, so this
        # withdrawal completes while the browser is waiting for input.
        self.catalog("withdraw", "alice", SHARE)
        changed = self.snapshot()
        rc, stdout, stderr = self.finish_browse(proc, b"1\n")
        self.assertEqual(rc, 1)
        self.assertEqual(stdout, b"")
        self.assertIn(b"unavailable:", stderr)
        self.assertIn(b"selection was withdrawn since it was listed; refresh and choose again", stderr)
        self.assertNotIn(b"Preview before import", stderr)
        # Old number 1 stays bound to withdrawn v1 and must not switch to v2,
        # which now has the same name and occupies the first position.
        self.assertEqual(self.snapshot(), changed)
        self.assertEqual(list(self.profile.iterdir()), [])
        self.assertEqual(self.engine.read_bytes(), SECRET)
        self.assertEqual([item["share"] for item in self.catalog("search")],
                         ["alice/firefly-demo@2.0.0"])

    def test_browse_other_entry_change_preserves_selected_entry(self):
        newer = RAW.replace(b"1.0.0", b"2.0.0")
        newer_sha = sha256(newer).hexdigest()
        self.catalog("submit", "alice", newer_sha, data=newer)
        proc = self.start_browse()
        self.assertIn(b"Available packages:", proc.stderr.readline())
        self.catalog("withdraw", "alice", SHARE)
        changed = self.snapshot()
        rc, stdout, stderr = self.finish_browse(proc, b"2\n")
        self.assertEqual(rc, 0, stderr)
        view = json.loads(stdout)
        self.assertEqual(view["selection"]["share"], "alice/firefly-demo@2.0.0")
        self.assertEqual(view["version"], "2.0.0")
        self.assertEqual(view["preview"]["package"]["sha256"], newer_sha)
        self.assertEqual(view["source"], "catalog")
        self.assertFalse(view["permissions"]["binding_written"])
        self.assertEqual(self.snapshot(), changed)
        self.assertEqual(list(self.profile.iterdir()), [])
        self.assertEqual(self.engine.read_bytes(), SECRET)

    def test_browse_rejects_same_share_changed_entry_after_revalidation(self):
        events = json.loads((self.store / "catalog").read_bytes()[32:].decode())
        self.assertEqual(events[0][:2], ["submit", "alice"])
        changed = RAW.replace(b"Firefly Demo", b"Firefly Changed")
        changed_sha = sha256(changed).hexdigest()
        self.assertNotEqual(changed_sha, SHA)
        events[0][2] = changed.decode()
        events[0][3] = changed_sha
        proc = self.start_browse()
        self.assertIn(b"Available packages:", proc.stderr.readline())
        with browser.catalog.locked(self.store) as catalog_id:
            browser.catalog.save(self.store / "catalog", catalog_id, events)
        changed_snapshot = self.snapshot()
        rc, stdout, stderr = self.finish_browse(proc, b"1\n")
        self.assertEqual(rc, 1)
        self.assertEqual(stdout, b"")
        self.assertIn(b"unavailable:", stderr)
        self.assertIn(b"selection changed since it was listed; refresh and choose again",
                      stderr)
        self.assertNotIn(b"Preview before import", stderr)
        self.assertEqual(self.snapshot(), changed_snapshot)
        self.assertEqual(list(self.profile.iterdir()), [])
        self.assertEqual(self.engine.read_bytes(), SECRET)

    def test_browse_rejects_raw_catalog_tamper_before_revalidation(self):
        proc = self.start_browse()
        self.assertIn(b"Available packages:", proc.stderr.readline())
        path = self.store / "catalog"
        tampered = path.read_bytes().replace(b"Firefly Demo", b"Firefly Tampered")
        self.assertNotEqual(tampered, path.read_bytes())
        path.write_bytes(tampered)
        changed_snapshot = self.snapshot()
        rc, stdout, stderr = self.finish_browse(proc, b"1\n")
        self.assertEqual(rc, 1)
        self.assertEqual(stdout, b"")
        self.assertIn(b"unavailable:", stderr)
        self.assertIn(b"private catalog conflict or corruption", stderr)
        self.assertNotIn(b"selection changed since it was listed", stderr)
        self.assertNotIn(b"Preview before import", stderr)
        self.assertEqual(self.snapshot(), changed_snapshot)
        self.assertEqual(list(self.profile.iterdir()), [])
        self.assertEqual(self.engine.read_bytes(), SECRET)

    def test_browse_revalidate_rejects_changed_key_fields(self):
        listed = {
            "author": "alice", "id": "firefly-demo", "version": "1.0.0",
            "name": "Firefly Demo", "sha256": SHA, "source": "catalog",
            "digest_checked": True, "verified": False, "share": SHARE,
        }
        history = {SHARE: dict(listed, withdrawn=False)}
        self.assertEqual(browser.revalidate("catalog-id", "catalog-id", listed,
                                            history, [listed]), listed)
        replacement = {
            "author": "bob", "id": "other", "version": "2.0.0",
            "name": "Firefly Changed", "sha256": "0" * 64, "source": "offline",
            "digest_checked": False, "verified": True, "share": "bob/other@2.0.0",
        }
        for field in browser.ENTRY_FIELDS:
            with self.subTest(field=field):
                changed = dict(listed, **{field: replacement[field]})
                with self.assertRaises(browser.Unavailable) as caught:
                    browser.revalidate("catalog-id", "catalog-id", listed,
                                       history, [changed])
                message = str(caught.exception)
                if field == "share":
                    self.assertIn("selection is no longer available; refresh and choose again",
                                  message)
                else:
                    self.assertIn("selection changed since it was listed; refresh and choose again",
                                  message)
        with self.assertRaises(browser.Unavailable) as caught:
            browser.revalidate("old-id", "new-id", listed, history, [listed])
        self.assertIn("catalog changed since it was listed; refresh and choose again",
                      str(caught.exception))
        withdrawn = {SHARE: dict(listed, withdrawn=True)}
        with self.assertRaises(browser.Unavailable) as caught:
            browser.revalidate("catalog-id", "catalog-id", listed, withdrawn, [listed])
        self.assertIn("selection was withdrawn since it was listed; refresh and choose again",
                      str(caught.exception))
        with self.assertRaises(browser.Unavailable) as caught:
            browser.revalidate("catalog-id", "catalog-id", listed, {}, [listed])
        self.assertIn("selection is no longer available; refresh and choose again",
                      str(caught.exception))
        with self.assertRaises(browser.Unavailable) as caught:
            browser.revalidate("catalog-id", "catalog-id", listed, history, [])
        self.assertIn("selection is no longer available; refresh and choose again",
                      str(caught.exception))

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
        # Cancelling after another process changes the catalog still returns
        # cancelled without revalidating, previewing or writing anything.
        proc = self.start_browse()
        self.assertIn(b"Available packages:", proc.stderr.readline())
        self.catalog("withdraw", "alice", SHARE)
        changed = self.snapshot()
        rc, stdout, stderr = self.finish_browse(proc, b"\n")
        self.assertEqual(rc, 0, stderr)
        self.assertEqual(json.loads(stdout), {"status": "cancelled", "binding_written": False})
        self.assertEqual(self.snapshot(), changed)
        self.assertEqual(list(self.profile.iterdir()), [])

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
